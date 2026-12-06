//! A module's stores in the lake (decision 0019 point 4): buckets of its
//! own, outside the warehouse, each with one user limited to it.
//!
//! ```yaml
//! requires:
//!   capabilities:
//!     - { name: lake, version: 1, protocols: [s3, mtls-gate], stores: [logs, metrics] }
//! ```
//!
//! The bucket is `qd-store-<module>-<name>`, never the warehouse `qd-lake`
//! (core decision 0101), so no warehouse policy reaches it. The agent
//! issues its keys as `lake-store-<name>-access-key` and
//! `lake-store-<name>-secret-key` in the module's `secrets/`.

use crate::model::RequiredCapability;
use crate::validate::{check_unique, invalid};
use crate::ManifestError;

/// The only capability whose requirement may name stores.
pub const STORES_CAPABILITY: &str = "lake";
/// The most stores a module asks for.
pub const MAX_STORES: usize = 4;
/// The longest store name.
pub const MAX_STORE_NAME: usize = 32;
/// Every store's bucket starts so.
pub const STORE_BUCKET_PREFIX: &str = "qd-store-";
/// Every file the agent issues for a store starts so: no
/// `secrets.generate` may take one.
pub const STORE_SECRET_PREFIX: &str = "lake-store-";
/// The longest bucket name S3 takes.
const MAX_BUCKET: usize = 63;

/// The bucket of the store `name` of `module`.
pub fn store_bucket(module: &str, name: &str) -> String {
    format!("{STORE_BUCKET_PREFIX}{module}-{name}")
}

/// The files of `secrets/` the agent issues for the store `name`: its
/// access key and its secret key.
pub fn store_secrets(name: &str) -> [String; 2] {
    [
        format!("{STORE_SECRET_PREFIX}{name}-access-key"),
        format!("{STORE_SECRET_PREFIX}{name}-secret-key"),
    ]
}

/// `[a-z0-9-]`, 1 to [`MAX_STORE_NAME`], at most [`MAX_STORES`], each once,
/// on the `lake` requirement only; the module's name a bucket's name
/// (no `_`) and its buckets at most 63 bytes.
pub(crate) fn validate(module: &str, required: &[RequiredCapability]) -> Result<(), ManifestError> {
    for c in required.iter().filter(|c| !c.stores.is_empty()) {
        let what = format!("requires {} {} stores", c.name, c.version);
        if c.name != STORES_CAPABILITY {
            return Err(invalid(format!(
                "{what}: only the {STORES_CAPABILITY:?} capability has stores"
            )));
        }
        if c.stores.len() > MAX_STORES {
            return Err(invalid(format!("{what}: at most {MAX_STORES}")));
        }
        if module.contains('_') {
            return Err(invalid(format!(
                "{what}: the module's name {module:?} has '_', which a bucket's name cannot"
            )));
        }
        for s in &c.stores {
            let ok = (1..=MAX_STORE_NAME).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !ok {
                return Err(invalid(format!(
                    "{what}: {s:?}: 1 to {MAX_STORE_NAME} of [a-z0-9-]"
                )));
            }
            let bucket = store_bucket(module, s);
            if bucket.len() > MAX_BUCKET || bucket.ends_with('-') || bucket.contains("--") {
                return Err(invalid(format!(
                    "{what}: {bucket:?} is not a bucket's name (at most {MAX_BUCKET}, \
                     no '--', not ending in '-')"
                )));
            }
        }
        check_unique(&what, c.stores.iter().map(String::as_str))?;
    }
    Ok(())
}
