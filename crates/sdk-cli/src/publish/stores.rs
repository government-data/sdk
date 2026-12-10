//! Where `qsdk publish|withdraw|support|origin` write a release origin
//! (decision 0033): an S3 bucket, at AWS or any S3-compatible service,
//! under a prefix (`s3://bucket[/prefix]`), or a local directory tree a
//! static HTTPS server (or a CDN) then serves as it is (`dir:PATH`). The
//! tree's layout is the bucket's: `index/<channel>.json` and `.sig`,
//! `packages/…`, `agents/…`, `reports/<version>/image-scan.json`.
//! [`HttpsReader`] reads one served over HTTPS (the probe of a move).

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::Store;

/// Every key under `prefix` of the inner store.
#[derive(Debug)]
pub struct Prefixed<S> {
    pub inner: S,
    pub prefix: String,
}

impl<S: Store> Prefixed<S> {
    pub fn new(inner: S, prefix: &str) -> Self {
        Self {
            inner,
            prefix: prefix.trim_matches('/').to_string(),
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

impl<S: Store> Store for Prefixed<S> {
    fn get_if_exists(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        self.inner.get_if_exists(&self.key(key))
    }

    fn put(&self, key: &str, body: Vec<u8>, content_type: &str) -> Result<(), String> {
        self.inner.put(&self.key(key), body, content_type)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, String> {
        let base = self.key("");
        Ok(self
            .inner
            .list(&self.key(prefix))?
            .into_iter()
            .filter_map(|k| k.strip_prefix(&base).map(str::to_string))
            .collect())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        self.inner.delete(&self.key(key))
    }
}

/// A local directory tree, written whole file by file (a temporary file
/// renamed), ready for a static server: no key leaves it.
#[derive(Debug, Clone)]
pub struct DirStore {
    pub root: PathBuf,
}

impl DirStore {
    pub fn new(root: &Path) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, key: &str) -> Result<PathBuf, String> {
        let ok = !key.is_empty()
            && !key.starts_with('/')
            && key
                .split('/')
                .all(|s| !s.is_empty() && s != "." && s != "..");
        if !ok {
            return Err(format!("{key:?} is not a key of the tree"));
        }
        Ok(self.root.join(key))
    }
}

impl Store for DirStore {
    fn get_if_exists(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        let path = self.path(key)?;
        match std::fs::read(&path) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    fn put(&self, key: &str, body: Vec<u8>, _content_type: &str) -> Result<(), String> {
        use std::io::Write;
        let path = self.path(key)?;
        let what = |e: std::io::Error| format!("{}: {e}", path.display());
        let dir = path.parent().unwrap_or(&self.root);
        std::fs::create_dir_all(dir).map_err(what)?;
        let partial = path.with_extension("partial");
        let mut f = std::fs::File::create(&partial).map_err(what)?;
        f.write_all(&body).map_err(what)?;
        f.sync_all().map_err(what)?;
        std::fs::rename(&partial, &path).map_err(what)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        let mut dirs = vec![self.root.clone()];
        while let Some(dir) = dirs.pop() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(e) => e,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{}: {e}", dir.display())),
            };
            for entry in entries {
                let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if let Ok(rel) = path.strip_prefix(&self.root) {
                    let key = rel.to_string_lossy().replace('\\', "/");
                    if key.starts_with(prefix) && !key.ends_with(".partial") {
                        out.push(key);
                    }
                }
            }
        }
        out.sort();
        Ok(out)
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        let path = self.path(key)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}

/// An origin served over HTTPS, read anonymously (the publisher holds no
/// installation's certificate): what a probe of a move reads. Read-only.
#[derive(Debug)]
pub struct HttpsReader {
    pub base: String,
    agent: ureq::Agent,
}

impl HttpsReader {
    pub fn new(base: &str) -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_global(Some(Duration::from_secs(120)))
            .build();
        Self {
            base: base.trim_end_matches('/').to_string(),
            agent: config.into(),
        }
    }
}

impl Store for HttpsReader {
    fn get_if_exists(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        let url = format!("{}/{key}", self.base);
        let r = self
            .agent
            .get(&url)
            .call()
            .map_err(|e| format!("GET {url}: {e}"))?;
        match r.status().as_u16() {
            200..=299 => r
                .into_body()
                .with_config()
                .limit(1 << 30)
                .read_to_vec()
                .map(Some)
                .map_err(|e| format!("GET {url}: {e}")),
            404 => Ok(None),
            s => Err(format!("GET {url}: {s}")),
        }
    }

    fn put(&self, key: &str, _: Vec<u8>, _: &str) -> Result<(), String> {
        Err(format!(
            "{}/{key}: an HTTPS origin is read-only here",
            self.base
        ))
    }

    fn list(&self, _prefix: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        Err(format!(
            "{}/{key}: an HTTPS origin is read-only here",
            self.base
        ))
    }
}

/// A store target as the options name it: `s3://bucket[/prefix]` or
/// `dir:PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    S3 { bucket: String, prefix: String },
    Dir(PathBuf),
}

impl Target {
    /// `s3://bucket[/prefix]`, `dir:PATH`, or a bare bucket name (the
    /// `--bucket` of decision 0001).
    pub fn parse(value: &str) -> Result<Self, String> {
        if let Some(path) = value.strip_prefix("dir:") {
            if path.is_empty() {
                return Err("dir: needs a path".into());
            }
            return Ok(Self::Dir(path.into()));
        }
        let rest = value.strip_prefix("s3://").unwrap_or(value);
        let probe = index_model::ReleaseOrigin {
            url: format!("s3://{rest}"),
            auth: "none".into(),
            registry: "r.example".into(),
            registry_auth: String::new(),
            registry_username: String::new(),
            region: None,
            endpoint: None,
            roles_anywhere: None,
            index_key: None,
            at: String::new(),
            note: String::new(),
        };
        match probe.location()? {
            index_model::Location::S3 { bucket, prefix } => Ok(Self::S3 { bucket, prefix }),
            index_model::Location::Https { .. } => Err(format!("{value:?} is not a store")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_tree_holds_the_bucket_s_layout() {
        let root = std::env::temp_dir().join(format!("qsdk-dir-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d = DirStore::new(&root);
        assert_eq!(d.get_if_exists("index/stable.json").unwrap(), None);
        d.put("index/stable.json", b"{}".to_vec(), "application/json")
            .unwrap();
        d.put("reports/i/a.json", b"a".to_vec(), "x").unwrap();
        assert_eq!(
            d.get_if_exists("index/stable.json").unwrap().unwrap(),
            b"{}"
        );
        assert_eq!(d.list("reports/").unwrap(), vec!["reports/i/a.json"]);
        d.delete("reports/i/a.json").unwrap();
        assert!(d.list("reports/").unwrap().is_empty());
        for bad in ["../x", "/etc/passwd", "a//b", ""] {
            assert!(d.put(bad, Vec::new(), "x").is_err(), "{bad}");
        }
        let p = Prefixed::new(d.clone(), "/qd/stable/");
        p.put("index/stable.json", b"p".to_vec(), "x").unwrap();
        assert!(root.join("qd/stable/index/stable.json").exists());
        assert_eq!(p.list("index/").unwrap(), vec!["index/stable.json"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn targets_are_read() {
        assert_eq!(
            Target::parse("s3://releases/qd/stable").unwrap(),
            Target::S3 {
                bucket: "releases".into(),
                prefix: "qd/stable".into()
            }
        );
        assert_eq!(
            Target::parse("qd-dev-releases").unwrap(),
            Target::S3 {
                bucket: "qd-dev-releases".into(),
                prefix: String::new()
            }
        );
        assert_eq!(
            Target::parse("dir:/srv/releases").unwrap(),
            Target::Dir("/srv/releases".into())
        );
        assert!(Target::parse("s3://Bad_Bucket").is_err());
        assert!(Target::parse("dir:").is_err());
    }
}
