//! Where off-host copies go: an S3-compatible bucket behind a port, so the
//! copy, the retention and the restore are tested with a map in memory.

use std::rc::Rc;

use aws_client::client::{Account, Bucket};
use aws_client::credentials::{Credentials, Static};
use aws_client::dev::DevEndpoint;
use aws_client::http::Https;

use super::Target;

/// An object store: S3's calls the copy needs.
pub trait Store {
    fn put(&self, key: &str, body: Vec<u8>) -> Result<(), String>;
    /// `None`: no such object.
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String>;
    /// Every key under `prefix`.
    fn list(&self, prefix: &str) -> Result<Vec<String>, String>;
    fn delete(&self, key: &str) -> Result<(), String>;
    /// The bucket's default retention under object lock: its mode and
    /// days; `None` without one.
    fn lock(&self) -> Result<Option<(String, u32)>, String> {
        Ok(None)
    }
}

/// The three files of a target's `tls_dir`.
pub fn tls_files(dir: &std::path::Path) -> crate::api::internal_files::InternalFiles {
    crate::api::internal_files::InternalFiles {
        ca: dir.join("ca.pem"),
        certificate: dir.join("certificate.pem"),
        private_key: dir.join("private-key.pem"),
    }
}

/// The target's bucket, with its access key; at AWS (virtual-hosted)
/// without an endpoint, path style at one.
pub struct S3 {
    bucket: Bucket,
}

impl std::fmt::Debug for S3 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3").finish_non_exhaustive()
    }
}

impl S3 {
    pub fn new(target: &Target) -> Result<Self, String> {
        let endpoint = match target.endpoint.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(url) => Some(DevEndpoint::parse_named(url, "endpoint")?),
        };
        let credentials = Static(Credentials {
            access_key_id: target.access_key_id.clone(),
            secret_access_key: target.secret_access_key.clone(),
            session_token: None,
            expiration: None,
        });
        let transport: Box<dyn aws_client::http::Transport> = match &target.tls_dir {
            None => Box::new(Https::default()),
            Some(dir) => {
                let connect = target
                    .connect
                    .as_deref()
                    .map(|c| {
                        c.parse()
                            .map_err(|_| format!("connect {c:?} is not address:port"))
                    })
                    .transpose()?;
                Box::new(crate::api::tls::Internal::with_timeout(
                    tls_files(dir),
                    connect,
                    std::time::Duration::from_secs(600),
                )?)
            }
        };
        let account =
            Account::new(&target.region, Box::new(credentials), transport).with_endpoint(endpoint);
        Ok(Self {
            bucket: Bucket::new(Rc::new(account), &target.bucket),
        })
    }
}

impl Store for S3 {
    fn put(&self, key: &str, body: Vec<u8>) -> Result<(), String> {
        self.bucket
            .put(key, body, "application/octet-stream")
            .map_err(|e| e.to_string())
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        self.bucket.get_if_exists(key).map_err(|e| e.to_string())
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>, String> {
        self.bucket.list(prefix).map_err(|e| e.to_string())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.bucket.delete(key).map_err(|e| e.to_string())
    }
    fn lock(&self) -> Result<Option<(String, u32)>, String> {
        self.bucket.object_lock().map_err(|e| e.to_string())
    }
}

/// A store in memory, for tests.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct Memory {
    pub objects: std::cell::RefCell<std::collections::BTreeMap<String, Vec<u8>>>,
    /// Every call fails with this, when set.
    pub down: std::cell::RefCell<Option<String>>,
    /// The bucket's default retention.
    pub lock: std::cell::RefCell<Option<(String, u32)>>,
}

#[cfg(test)]
impl Memory {
    fn up(&self) -> Result<(), String> {
        match self.down.borrow().as_ref() {
            Some(why) => Err(why.clone()),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
impl Store for Memory {
    fn put(&self, key: &str, body: Vec<u8>) -> Result<(), String> {
        self.up()?;
        self.objects.borrow_mut().insert(key.into(), body);
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        self.up()?;
        Ok(self.objects.borrow().get(key).cloned())
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>, String> {
        self.up()?;
        Ok(self
            .objects
            .borrow()
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.up()?;
        self.objects.borrow_mut().remove(key);
        Ok(())
    }
    fn lock(&self) -> Result<Option<(String, u32)>, String> {
        self.up()?;
        Ok(self.lock.borrow().clone())
    }
}
