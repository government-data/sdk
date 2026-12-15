//! The origin's secrets (decision 0033), kept on the server and never in
//! agent.toml, a log or the core: an S3 access key
//! (`/etc/government-data/origin/access-key`, TOML `access_key_id` and
//! `secret_access_key`) and a registry's password
//! (`/etc/government-data/origin/registry-password`, its one line). Both
//! `0600`, root's.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::paths::Paths;

/// The origin's secrets, as read.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secrets {
    pub access_key: Option<(String, String)>,
    pub registry_password: Option<String>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secrets")
            .field("access_key", &self.access_key.is_some())
            .field("registry_password", &self.registry_password.is_some())
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccessKey {
    access_key_id: String,
    secret_access_key: String,
}

pub fn access_key_file(paths: &Paths) -> PathBuf {
    paths.config_dir().join("origin/access-key")
}

pub fn registry_password_file(paths: &Paths) -> PathBuf {
    paths.config_dir().join("origin/registry-password")
}

impl Secrets {
    /// The installation's: whichever file is there.
    pub fn load(paths: &Paths) -> Result<Self, String> {
        Self::read(
            Some(&access_key_file(paths)),
            Some(&registry_password_file(paths)),
        )
    }

    /// From the files named (a missing file: none).
    pub fn read(access_key: Option<&Path>, password: Option<&Path>) -> Result<Self, String> {
        let text = |p: &Path| match std::fs::read_to_string(p) {
            Ok(t) => Ok(Some(t)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", p.display())),
        };
        let mut s = Self::default();
        if let Some(t) = access_key.map(text).transpose()?.flatten() {
            let k: AccessKey = toml::from_str(&t).map_err(|e| {
                format!(
                    "{} is not access_key_id and secret_access_key: {}",
                    access_key.unwrap_or(Path::new("")).display(),
                    e.message()
                )
            })?;
            s.access_key = Some((k.access_key_id, k.secret_access_key));
        }
        if let Some(t) = password.map(text).transpose()?.flatten() {
            let p = t.trim_end_matches(['\n', '\r']).to_string();
            if !p.is_empty() {
                s.registry_password = Some(p);
            }
        }
        Ok(s)
    }

    /// The secrets of `other` that are set, over these.
    #[must_use]
    pub fn over(mut self, other: Secrets) -> Self {
        if other.access_key.is_some() {
            self.access_key = other.access_key;
        }
        if other.registry_password.is_some() {
            self.registry_password = other.registry_password;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_are_read_and_never_printed() {
        let dir = std::env::temp_dir().join(format!("agent-origin-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("access-key");
        let pw = dir.join("registry-password");
        assert_eq!(
            Secrets::read(Some(&key), Some(&pw)).unwrap(),
            Secrets::default()
        );
        std::fs::write(&key, "access_key_id = \"AK\"\nsecret_access_key = \"SK\"\n").unwrap();
        std::fs::write(&pw, "hunter2\n").unwrap();
        let s = Secrets::read(Some(&key), Some(&pw)).unwrap();
        assert_eq!(s.access_key, Some(("AK".into(), "SK".into())));
        assert_eq!(s.registry_password.as_deref(), Some("hunter2"));
        let shown = format!("{s:?}");
        assert!(
            !shown.contains("SK") && !shown.contains("hunter2"),
            "{shown}"
        );
        std::fs::write(&key, "secret = \"x\"\n").unwrap();
        let err = Secrets::read(Some(&key), None).unwrap_err();
        assert!(!err.contains("\"x\""), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
