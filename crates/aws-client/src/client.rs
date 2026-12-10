//! An AWS account as one set of credentials reaches it ([`Account`]), and
//! the S3 calls on the release bucket ([`Bucket`]): get and put an object,
//! signed with SigV4.

use std::rc::Rc;

use chrono::Utc;

use crate::credentials::CredentialSource;
use crate::dev::DevEndpoint;
use crate::http::{Request, Response, Transport};
use crate::sigv4::{payload_hash, sign, uri_encode};

/// Why an AWS call did not do what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AwsError {
    /// AWS said no (403): a revoked certificate, or an object the role may
    /// not read. Without `s3:ListBucket`, a missing object is also a 403.
    Denied(String),
    /// No answer, or one that says to try later (5xx, throttling).
    Unavailable(String),
    /// Any other answer.
    Failed(String),
}

impl std::fmt::Display for AwsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(m) => write!(f, "denied: {m}"),
            Self::Unavailable(m) => write!(f, "unavailable: {m}"),
            Self::Failed(m) => write!(f, "{m}"),
        }
    }
}

/// An AWS account as one set of credentials reaches it: its region, its
/// credentials and the way out. Every client of a service shares it.
pub struct Account {
    region: String,
    credentials: Box<dyn CredentialSource>,
    transport: Box<dyn Transport>,
    /// The development mode's one endpoint ([`crate::dev`]), or AWS's own.
    endpoint: Option<DevEndpoint>,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("region", &self.region)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl Account {
    pub fn new(
        region: &str,
        credentials: Box<dyn CredentialSource>,
        transport: Box<dyn Transport>,
    ) -> Self {
        Self {
            region: region.into(),
            credentials,
            transport,
            endpoint: None,
        }
    }

    /// Every call to `endpoint` instead of AWS's own endpoints (the
    /// development mode, [`crate::dev`]); `None` keeps AWS's.
    #[must_use]
    pub fn with_endpoint(mut self, endpoint: Option<DevEndpoint>) -> Self {
        self.endpoint = endpoint;
        self
    }

    pub fn region(&self) -> &str {
        &self.region
    }

    /// The development mode's endpoint, when the account is in it.
    pub fn endpoint(&self) -> Option<&DevEndpoint> {
        self.endpoint.as_ref()
    }

    /// The base URL of a service whose AWS host is
    /// `<prefix>.<region>.amazonaws.com` (`kms`, `api.ecr`, …), without a
    /// trailing `/`: the development endpoint when there is one.
    pub fn service_url(&self, prefix: &str) -> String {
        match &self.endpoint {
            Some(e) => e.url().to_string(),
            None => format!("https://{prefix}.{}.amazonaws.com", self.region),
        }
    }

    /// Sign `request` for `service` and send it; `what` names it in errors.
    pub fn send(&self, service: &str, request: Request, what: &str) -> Result<Response, AwsError> {
        let r = self.send_unchecked(service, request, what)?;
        check(what, r)
    }

    /// As [`Account::send`], with the answer whatever its status.
    pub fn send_unchecked(
        &self,
        service: &str,
        mut request: Request,
        what: &str,
    ) -> Result<Response, AwsError> {
        let credentials = self.credentials.credentials().map_err(|e| {
            if e.contains("AccessDenied") {
                AwsError::Denied(e)
            } else {
                AwsError::Unavailable(e)
            }
        })?;
        sign(
            &mut request,
            &credentials,
            &self.region,
            service,
            Utc::now(),
        )
        .map_err(AwsError::Failed)?;
        self.transport
            .send(request)
            .map_err(|e| AwsError::Unavailable(format!("{what}: {e}")))
    }
}

/// The release bucket, as the account's credentials may reach it.
#[derive(Debug, Clone)]
pub struct Bucket {
    account: Rc<Account>,
    bucket: String,
}

impl Bucket {
    pub fn new(account: Rc<Account>, bucket: &str) -> Self {
        Self {
            account,
            bucket: bucket.into(),
        }
    }

    /// The bucket's URL, without a trailing `/`: virtual-hosted at AWS,
    /// path style at the development endpoint (an emulator's one host).
    fn base(&self) -> String {
        match &self.account.endpoint {
            Some(e) => format!("{}/{}", e.url(), self.bucket),
            None => format!(
                "https://{}.s3.{}.amazonaws.com",
                self.bucket, self.account.region
            ),
        }
    }

    fn url(&self, key: &str) -> String {
        format!("{}/{}", self.base(), uri_encode(key, true))
    }

    /// `GetObject`.
    pub fn get(&self, key: &str) -> Result<Vec<u8>, AwsError> {
        let request = Request::new("GET", &self.url(key));
        let r = self.send(request)?;
        Ok(r.body)
    }

    /// `GetObject`, with `None` for an object that is not there. S3 says
    /// 404 only to a role that may list the bucket; to others it says 403.
    pub fn get_if_exists(&self, key: &str) -> Result<Option<Vec<u8>>, AwsError> {
        let request = Request::new("GET", &self.url(key));
        let (what, request) = self.prepare(request);
        let r = self.account.send_unchecked("s3", request, &what)?;
        if r.status == 404 {
            return Ok(None);
        }
        check(&what, r).map(|r| Some(r.body))
    }

    /// `PutObject`.
    pub fn put(&self, key: &str, body: Vec<u8>, content_type: &str) -> Result<(), AwsError> {
        let mut request = Request::new("PUT", &self.url(key));
        request
            .headers
            .push(("content-type".into(), content_type.into()));
        request.body = body;
        self.send(request).map(|_| ())
    }

    /// `DeleteObject`. In a versioned bucket it leaves a delete marker: the
    /// bytes stay as a noncurrent version until the bucket's lifecycle
    /// expires them. Deleting a key that is not there succeeds.
    pub fn delete(&self, key: &str) -> Result<(), AwsError> {
        self.send(Request::new("DELETE", &self.url(key)))
            .map(|_| ())
    }

    /// `GetObjectLockConfiguration`: the bucket's default retention, its
    /// mode and days (`None` when the bucket has no lock or no default
    /// rule).
    pub fn object_lock(&self) -> Result<Option<(String, u32)>, AwsError> {
        let request = Request::new("GET", &format!("{}?object-lock=", self.url("")));
        let (what, request) = self.prepare(request);
        let r = self.account.send_unchecked("s3", request, &what)?;
        if r.status == 404 {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&check(&what, r)?.body).into_owned();
        let mode = elements(&text, "Mode").into_iter().next();
        let days = elements(&text, "Days")
            .into_iter()
            .next()
            .and_then(|d| d.parse().ok())
            .or_else(|| {
                elements(&text, "Years")
                    .into_iter()
                    .next()
                    .and_then(|y| y.parse::<u32>().ok())
                    .map(|y| y * 365)
            });
        Ok(mode.zip(days))
    }

    /// `ListObjectsV2`: every key under `prefix`, page after page.
    pub fn list(&self, prefix: &str) -> Result<Vec<String>, AwsError> {
        let mut keys = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut url = format!(
                "{}?list-type=2&prefix={}",
                self.url(""),
                uri_encode(prefix, false)
            );
            if let Some(t) = &token {
                url.push_str(&format!("&continuation-token={}", uri_encode(t, false)));
            }
            let body = self.send(Request::new("GET", &url))?.body;
            let text = String::from_utf8_lossy(&body);
            keys.extend(elements(&text, "Key"));
            let truncated =
                elements(&text, "IsTruncated").first().map(String::as_str) == Some("true");
            token = elements(&text, "NextContinuationToken").into_iter().next();
            if !truncated || token.is_none() {
                return Ok(keys);
            }
        }
    }

    fn send(&self, request: Request) -> Result<Response, AwsError> {
        let (what, request) = self.prepare(request);
        self.account.send("s3", request, &what)
    }

    /// The request with its payload's hash, and how errors name it.
    fn prepare(&self, mut request: Request) -> (String, Request) {
        request
            .headers
            .push(("x-amz-content-sha256".into(), payload_hash(&request.body)));
        let base = self.base();
        let path = request.url.strip_prefix(&base).unwrap_or(&request.url);
        let what = format!("{} s3://{}{path}", request.method, self.bucket);
        (what, request)
    }
}

/// The text of every `<tag>` element of an S3 answer, its entities read.
fn elements(xml: &str, tag: &str) -> Vec<String> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let Some(end) = after.find(&close) else { break };
        out.push(
            after[..end]
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&amp;", "&"),
        );
        rest = &after[end + close.len()..];
    }
    out
}

/// A 2xx answer, or the error its status and S3 code say.
pub fn check(what: &str, r: Response) -> Result<Response, AwsError> {
    if (200..300).contains(&r.status) {
        return Ok(r);
    }
    let code = error_code(&r.body).unwrap_or_default();
    let m = format!("{what}: {} {code}", r.status);
    Err(match r.status {
        403 => AwsError::Denied(m),
        _ if code.contains("AccessDenied") => AwsError::Denied(m),
        429 | 500..=599 => AwsError::Unavailable(m),
        _ if code.contains("Throttl") || code == "SlowDown" => AwsError::Unavailable(m),
        _ => AwsError::Failed(m),
    })
}

/// The `<Code>` of an S3 XML error, or the `__type` of a JSON one.
fn error_code(body: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(body).ok()?;
    if let Some(start) = text.find("<Code>") {
        let rest = &text[start + 6..];
        return rest.find("</Code>").map(|end| rest[..end].to_string());
    }
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let t = json.get("__type")?.as_str()?;
    Some(t.rsplit('#').next().unwrap_or(t).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{bucket, FakeAws};

    #[test]
    fn a_listing_reads_every_page() {
        let aws = FakeAws::default();
        aws.answer(
            "GET /?list-type=2&prefix=reports%2F&continuation-token=t%2B1",
            200,
            b"<ListBucketResult><IsTruncated>false</IsTruncated>\
              <Contents><Key>reports/b/2.json</Key></Contents></ListBucketResult>",
        );
        aws.answer(
            "GET /?list-type=2&prefix=reports%2F",
            200,
            b"<ListBucketResult><IsTruncated>true</IsTruncated>\
              <NextContinuationToken>t+1</NextContinuationToken>\
              <Contents><Key>reports/a/1&amp;x.json</Key></Contents>\
              <Contents><Key>reports/a/2.json</Key></Contents></ListBucketResult>",
        );
        let keys = bucket(&aws).list("reports/").unwrap();
        assert_eq!(
            keys,
            ["reports/a/1&x.json", "reports/a/2.json", "reports/b/2.json"]
        );
        assert_eq!(aws.sent.borrow().len(), 2);
    }

    #[test]
    fn an_object_is_read_with_a_signed_request() {
        let aws = FakeAws::default();
        aws.answer("GET /index/stable.json", 200, b"{}");
        assert_eq!(bucket(&aws).get("index/stable.json").unwrap(), b"{}");
        let sent = aws.sent.borrow();
        let r = &sent[0];
        assert_eq!(
            r.url,
            "https://releases.s3.us-east-1.amazonaws.com/index/stable.json"
        );
        let auth = r.header("authorization").unwrap();
        assert!(
            auth.starts_with("AWS4-HMAC-SHA256 Credential=ASIAEXAMPLE/"),
            "{auth}"
        );
        assert!(auth.contains("/us-east-1/s3/aws4_request"), "{auth}");
        assert_eq!(r.header("x-amz-security-token"), Some("token"));
        assert_eq!(
            r.header("x-amz-content-sha256"),
            Some(payload_hash(b"").as_str())
        );
    }

    #[test]
    fn an_object_is_written_with_its_hash_signed() {
        let aws = FakeAws::default();
        aws.answer("PUT /reports/inst-1/r.json", 200, b"");
        bucket(&aws)
            .put(
                "reports/inst-1/r.json",
                b"{\"a\":1}".to_vec(),
                "application/json",
            )
            .unwrap();
        let r = &aws.sent.borrow()[0];
        assert_eq!(
            r.header("x-amz-content-sha256"),
            Some(payload_hash(b"{\"a\":1}").as_str())
        );
        assert_eq!(r.header("content-type"), Some("application/json"));
        assert!(r
            .header("authorization")
            .unwrap()
            .contains("content-type;host;"));
    }

    #[test]
    fn an_object_is_deleted_with_a_signed_request() {
        let aws = FakeAws::default();
        aws.answer("DELETE /backups/a/manifest.qdb", 204, b"");
        bucket(&aws).delete("backups/a/manifest.qdb").unwrap();
        let r = &aws.sent.borrow()[0];
        assert_eq!(r.method, "DELETE");
        assert!(r.header("authorization").is_some());
    }

    #[test]
    fn answers_become_errors_by_status() {
        let aws = FakeAws::default();
        let denied = b"<Error><Code>AccessDenied</Code><Message>no</Message></Error>";
        aws.answer("GET /index/a.json", 403, denied);
        aws.answer(
            "GET /index/b.json",
            503,
            b"<Error><Code>SlowDown</Code></Error>",
        );
        aws.answer(
            "GET /index/c.json",
            400,
            b"<Error><Code>BadDigest</Code></Error>",
        );
        let b = bucket(&aws);
        let err = b.get("index/a.json").unwrap_err();
        assert_eq!(
            err,
            AwsError::Denied("GET s3://releases/index/a.json: 403 AccessDenied".into())
        );
        assert!(matches!(
            b.get("index/b.json"),
            Err(AwsError::Unavailable(_))
        ));
        assert!(
            matches!(b.get("index/c.json"), Err(AwsError::Failed(m)) if m.contains("BadDigest"))
        );
        // No answer at all.
        assert!(matches!(
            b.get("index/d.json"),
            Err(AwsError::Unavailable(_))
        ));
        // Not there, to a role that may list the bucket.
        aws.answer(
            "GET /index/e.json",
            404,
            b"<Error><Code>NoSuchKey</Code></Error>",
        );
        assert_eq!(b.get_if_exists("index/e.json").unwrap(), None);
        aws.answer("GET /index/f.json", 200, b"{}");
        assert_eq!(b.get_if_exists("index/f.json").unwrap().unwrap(), b"{}");
        assert!(matches!(
            b.get_if_exists("index/a.json"),
            Err(AwsError::Denied(_))
        ));
        assert_eq!(
            error_code(br#"{"__type":"com.amazon#AccessDeniedException"}"#).unwrap(),
            "AccessDeniedException"
        );
    }
}
