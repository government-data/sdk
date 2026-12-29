//! An entity's configuration release (decision 0024).
//!
//! A release is a deterministic archive of YAML files from the entity's
//! repository: the catalog's mappings and rules, and the entity's Superset
//! dashboards as their export, described by `configuration.yaml`
//! ([`Manifest`]): the repository, the version and its tag, the commit, the
//! platform versions it was checked against and every file's SHA-256.
//!
//! [`paths`] says which files a release may carry (an allowlist), [`secrets`]
//! refuses a file that carries a credential, [`sums`] reads `SHA256SUMS`, and
//! [`Release::verify`] makes the agent's checks of a release before anything
//! reaches the core: the files against the manifest, the recorded
//! repository against the installation's, the platform range.
//!
//! Pure: no file, no archive, no network.

pub mod dimensions;
mod error;
pub mod governed;
mod manifest;
pub mod paths;
mod release;
pub mod secrets;
pub mod sums;

pub use error::Refusal;
pub use manifest::{FileHash, Manifest, FORMAT, MANIFEST};
pub use release::{hashes, DatasetFiles, Expected, Release, SeedStep};

/// The archive's name for `version`: `configuration-<version>.tar.gz`.
pub fn archive_name(version: &semver::Version) -> String {
    format!("configuration-{version}.tar.gz")
}

/// A file's SHA-256, lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(bytes))
}
