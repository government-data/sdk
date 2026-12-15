//! The off-host copies' target and how secret files are written.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::target_file;
use crate::paths::Paths;

fn default_prefix() -> String {
    "government-data".into()
}
fn default_region() -> String {
    "us-east-1".into()
}
fn default_keep() -> usize {
    14
}
fn default_keep_days() -> u32 {
    30
}
fn default_every() -> u32 {
    24
}
fn default_warn() -> u32 {
    36
}

/// The target: an S3-compatible bucket and an access key to it.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub bucket: String,
    #[serde(default = "default_prefix")]
    pub prefix: String,
    #[serde(default = "default_region")]
    pub region: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    pub access_key_id: String,
    pub secret_access_key: String,
    #[serde(default = "default_keep")]
    pub keep: usize,
    #[serde(default = "default_keep_days")]
    pub keep_days: u32,
    #[serde(default = "default_every")]
    pub every_hours: u32,
    #[serde(default = "default_warn")]
    pub warn_after_hours: u32,
    /// Where to connect instead of resolving the endpoint's host
    /// (`address:port`): the lake's machine, whose name is no DNS name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<String>,
    /// A folder with `ca.pem`, `certificate.pem` and `private-key.pem`:
    /// the server is checked against that CA alone and the certificate is
    /// presented (the lake's gate, decision 0034). The agent's own
    /// `/etc/government-data/internal`, or a recovery kit's copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_dir: Option<PathBuf>,
}

/// The access key is never printed.
impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("bucket", &self.bucket)
            .field("prefix", &self.prefix)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

/// A TOML basic string (JSON's escapes are TOML's for these).
fn quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

impl Target {
    /// A new target with the defaults.
    pub fn new(bucket: &str, access_key_id: &str, secret_access_key: &str) -> Self {
        Self {
            bucket: bucket.into(),
            prefix: default_prefix(),
            region: default_region(),
            endpoint: None,
            access_key_id: access_key_id.into(),
            secret_access_key: secret_access_key.into(),
            keep: default_keep(),
            keep_days: default_keep_days(),
            every_hours: default_every(),
            warn_after_hours: default_warn(),
            connect: None,
            tls_dir: None,
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let t: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        t.check()?;
        Ok(t)
    }

    pub fn check(&self) -> Result<(), String> {
        let bucket_ok = (3..=63).contains(&self.bucket.len())
            && self
                .bucket
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-'));
        if !bucket_ok {
            return Err(format!("bucket {:?} is not a bucket's name", self.bucket));
        }
        let prefix_ok = self
            .prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'));
        if !prefix_ok || self.prefix.contains("..") {
            return Err(format!(
                "prefix {:?}: letters, digits, / - _ . only",
                self.prefix
            ));
        }
        if self.access_key_id.trim().is_empty() || self.secret_access_key.trim().is_empty() {
            return Err("the access key id and its secret are both needed".into());
        }
        if let Some(e) = self.endpoint.as_deref().filter(|e| !e.trim().is_empty()) {
            aws_client::dev::DevEndpoint::parse_named(e, "endpoint")?;
        }
        if let Some(c) = &self.connect {
            c.parse::<std::net::SocketAddr>()
                .map_err(|_| format!("connect {c:?} is not address:port"))?;
        }
        if self.tls_dir.is_some() && self.endpoint.is_none() {
            return Err("tls_dir needs an endpoint".into());
        }
        Ok(())
    }

    /// The file's text.
    pub fn to_toml(&self) -> String {
        let mut s =
            String::from("# The off-host copies' target (qd backup remote set; decision 0034).\n");
        s.push_str(&format!("bucket = {}\n", quoted(&self.bucket)));
        s.push_str(&format!("prefix = {}\n", quoted(&self.prefix)));
        s.push_str(&format!("region = {}\n", quoted(&self.region)));
        if let Some(e) = &self.endpoint {
            s.push_str(&format!("endpoint = {}\n", quoted(e)));
        }
        s.push_str(&format!(
            "access_key_id = {}\n",
            quoted(&self.access_key_id)
        ));
        s.push_str(&format!(
            "secret_access_key = {}\n",
            quoted(&self.secret_access_key)
        ));
        s.push_str(&format!("keep = {}\n", self.keep));
        s.push_str(&format!("keep_days = {}\n", self.keep_days));
        s.push_str(&format!("every_hours = {}\n", self.every_hours));
        s.push_str(&format!("warn_after_hours = {}\n", self.warn_after_hours));
        if let Some(c) = &self.connect {
            s.push_str(&format!("connect = {}\n", quoted(c)));
        }
        if let Some(d) = &self.tls_dir {
            s.push_str(&format!("tls_dir = {}\n", quoted(&d.to_string_lossy())));
        }
        s
    }

    /// The installation's target, `None` when none is set.
    pub fn load(paths: &Paths) -> Result<Option<Self>, String> {
        Self::load_file(&target_file(paths))
    }

    /// The target in `file`, `None` when there is none.
    pub fn load_file(file: &Path) -> Result<Option<Self>, String> {
        let file = file.to_path_buf();
        match std::fs::read_to_string(&file) {
            Ok(text) => Self::parse(&text)
                .map(Some)
                .map_err(|e| format!("{}: {e}", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", file.display())),
        }
    }

    /// Where it is, for people: `s3://bucket/prefix at endpoint`.
    pub fn describe(&self) -> String {
        let at = self
            .endpoint
            .as_deref()
            .map_or_else(|| format!("AWS {}", self.region), str::to_string);
        format!(
            "s3://{}/{} at {at}",
            self.bucket,
            self.prefix.trim_matches('/')
        )
    }
}

/// `bytes` written whole at `file`, `0600`, its folder `0700`.
pub fn write_secret(file: &Path, bytes: &[u8]) -> Result<(), String> {
    let what = |e: std::io::Error| format!("{}: {e}", file.display());
    if let Some(dir) = file.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(what)?;
    }
    let mut partial = file.as_os_str().to_owned();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    let _ = std::fs::remove_file(&partial);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)
        .map_err(what)?;
    f.write_all(bytes).map_err(what)?;
    f.sync_all().map_err(what)?;
    std::fs::rename(&partial, file).map_err(what)
}
