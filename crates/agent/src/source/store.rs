//! Where the signed index, the packages and the agent's binaries are read
//! (decision 0033): an S3 bucket under a prefix, or an HTTPS base. The
//! store only carries bytes: the index's signature, each package's SHA-256
//! and each image's digest are checked by the caller, whatever the store.

use aws_client::client::{AwsError, Bucket};
use aws_client::http::{Request, Transport};
use aws_client::sigv4::uri_encode;

/// A release origin's files.
pub trait OriginStore {
    /// The object at `key` (relative to the origin: `index/stable.json`,
    /// `packages/core/1.4.0.tar.gz`).
    fn get(&self, key: &str) -> Result<Vec<u8>, AwsError>;
    /// Write a report at `key`; `Ok(false)` when this store takes none (an
    /// HTTPS server or an anonymous bucket is read-only).
    fn put(&self, key: &str, body: Vec<u8>, content_type: &str) -> Result<bool, AwsError>;
    /// The store in words, for logs (no credential, no ARN).
    fn describe(&self) -> String;
}

/// A bucket, every key under `prefix` (empty: the root).
#[derive(Debug, Clone)]
pub struct S3Store {
    pub bucket: Bucket,
    pub prefix: String,
    pub name: String,
}

impl S3Store {
    pub fn new(bucket: Bucket, name: &str, prefix: &str) -> Self {
        Self {
            bucket,
            prefix: prefix.trim_matches('/').to_string(),
            name: name.into(),
        }
    }

    fn key(&self, key: &str) -> String {
        if self.prefix.is_empty() {
            key.to_string()
        } else {
            format!("{}/{key}", self.prefix)
        }
    }
}

impl OriginStore for S3Store {
    fn get(&self, key: &str) -> Result<Vec<u8>, AwsError> {
        self.bucket.get(&self.key(key))
    }

    fn put(&self, key: &str, body: Vec<u8>, content_type: &str) -> Result<bool, AwsError> {
        self.bucket
            .put(&self.key(key), body, content_type)
            .map(|()| true)
    }

    fn describe(&self) -> String {
        if self.prefix.is_empty() {
            format!("s3://{}", self.name)
        } else {
            format!("s3://{}/{}", self.name, self.prefix)
        }
    }
}

/// A bucket at its root, as decision 0032's origin was.
impl OriginStore for Bucket {
    fn get(&self, key: &str) -> Result<Vec<u8>, AwsError> {
        Bucket::get(self, key)
    }

    fn put(&self, key: &str, body: Vec<u8>, content_type: &str) -> Result<bool, AwsError> {
        Bucket::put(self, key, body, content_type).map(|()| true)
    }

    fn describe(&self) -> String {
        "the release bucket".into()
    }
}

/// A static HTTPS server (or a public bucket's URL): `GET <base>/<key>`.
pub struct HttpsStore {
    /// Without a trailing `/`.
    pub base: String,
    pub transport: Box<dyn Transport>,
}

impl std::fmt::Debug for HttpsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpsStore")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl OriginStore for HttpsStore {
    fn get(&self, key: &str) -> Result<Vec<u8>, AwsError> {
        let url = format!(
            "{}/{}",
            self.base.trim_end_matches('/'),
            uri_encode(key, true)
        );
        let what = format!("GET {url}");
        let r = self
            .transport
            .send(Request::new("GET", &url))
            .map_err(|e| AwsError::Unavailable(format!("{what}: {e}")))?;
        match r.status {
            200..=299 => Ok(r.body),
            401 | 403 => Err(AwsError::Denied(format!("{what}: {}", r.status))),
            408 | 429 | 500..=599 => Err(AwsError::Unavailable(format!("{what}: {}", r.status))),
            404 => Err(AwsError::Failed(format!("{what}: not found (404)"))),
            s => Err(AwsError::Failed(format!("{what}: {s}"))),
        }
    }

    fn put(&self, _key: &str, _body: Vec<u8>, _content_type: &str) -> Result<bool, AwsError> {
        Ok(false)
    }

    fn describe(&self) -> String {
        self.base.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_client::fake::{bucket, FakeAws};

    #[test]
    fn a_prefix_goes_before_every_key() {
        let aws = FakeAws::default();
        aws.answer("GET /qd/stable-path/index/stable.json", 200, b"{}");
        aws.answer("PUT /qd/stable-path/reports/i/x.json", 200, b"");
        let s = S3Store::new(bucket(&aws), "releases", "/qd/stable-path/");
        assert_eq!(s.get("index/stable.json").unwrap(), b"{}");
        assert!(s
            .put("reports/i/x.json", b"{}".to_vec(), "application/json")
            .unwrap());
        assert_eq!(s.describe(), "s3://releases/qd/stable-path");
        let root = S3Store::new(bucket(&aws), "releases", "");
        assert_eq!(root.key("index/stable.json"), "index/stable.json");
    }

    #[test]
    fn an_https_store_reads_by_status_and_takes_no_report() {
        let fake = FakeAws::default();
        fake.answer("GET /qd/index/stable.json", 200, b"index");
        fake.answer("GET /qd/packages/missing.tar.gz", 404, b"");
        fake.answer("GET /qd/packages/denied.tar.gz", 403, b"");
        fake.answer("GET /qd/packages/later.tar.gz", 503, b"");
        let s = HttpsStore {
            base: "https://releases.example/qd/".into(),
            transport: Box::new(fake.clone()),
        };
        assert_eq!(s.get("index/stable.json").unwrap(), b"index");
        assert!(
            matches!(s.get("packages/missing.tar.gz"), Err(AwsError::Failed(m)) if m.contains("404"))
        );
        assert!(matches!(
            s.get("packages/denied.tar.gz"),
            Err(AwsError::Denied(_))
        ));
        assert!(matches!(
            s.get("packages/later.tar.gz"),
            Err(AwsError::Unavailable(_))
        ));
        assert!(!s.put("reports/x", Vec::new(), "x").unwrap());
        assert_eq!(fake.sent.borrow()[0].header("authorization"), None);
    }
}
