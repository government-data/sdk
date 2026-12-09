//! The index's model and the rules every index must keep.

use std::collections::{BTreeMap, BTreeSet};

use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

use crate::IndexError;

/// The only index format this crate reads. A field that restricts who may
/// take a version comes with a new format, so an older agent refuses the
/// index rather than ignoring the restriction. An optional field that does
/// not (a module's `provides` and `requires`, which order its packages) is
/// added within the format: an older agent ignores it.
pub const FORMAT: u32 = 1;

/// A channel's index: `index/<channel>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub format: u32,
    pub channel: Channel,
    /// Grows with every index published on the channel. An agent refuses an
    /// index lower than the last it accepted (a replayed old index).
    pub sequence: u64,
    /// When it was published (RFC 3339): for people, not for decisions.
    pub published_at: String,
    pub versions: Vec<PlatformVersion>,
}

/// Where a version is published.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// Platform versions.
    Stable,
    /// Rebuilt images of the same versions: security fixes, no migrations.
    Patch,
}

/// One platform version: what goes together, and to whom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformVersion {
    pub version: Version,
    /// The installed versions it can be applied on.
    pub upgrade_from: VersionReq,
    /// Whether the previous version runs on the database this one leaves.
    /// `false` means going back is restoring the backup.
    #[serde(default = "yes")]
    pub reversible: bool,
    /// A security fix that may skip the maintenance window.
    #[serde(default)]
    pub urgent: bool,
    /// Held back for everyone (the brake, or by hand).
    #[serde(default)]
    pub paused: bool,
    pub rollout: Rollout,
    /// Every module of the platform at this version, by its name.
    pub modules: BTreeMap<String, Module>,
    #[serde(default)]
    pub notes: String,
    /// The update agent this version ships, per machine architecture (gap
    /// 6 of the update tests): an agent takes it, verified, before it
    /// applies the version. Optional within the format: an older agent
    /// ignores it and keeps itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Agent>,
}

/// The update agent a platform version ships.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    /// Its version: an agent never takes one older than itself.
    pub version: Version,
    /// Its binary for each architecture, by Rust's name of it (`x86_64`,
    /// `aarch64`).
    pub binaries: BTreeMap<String, Binary>,
}

/// A binary in the release bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binary {
    /// Its key, under `agents/`.
    pub key: String,
    /// Its SHA-256, 64 lowercase hex.
    pub sha256: String,
}

fn yes() -> bool {
    true
}

/// Who gets a version: the pilots, then a share of the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rollout {
    /// The pilot installations, as [`crate::installation_hash`] of their ids:
    /// the index never names an installation.
    #[serde(default)]
    pub pilots: Vec<String>,
    /// The share of the other installations, 0 to 100, by
    /// [`crate::bucket`]. 0 is pilots only; 100 is everyone.
    pub percent: u8,
}

/// A module at one version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Module {
    pub version: Version,
    /// Its images by name, each pinned by digest
    /// (`<repository>@sha256:<64 hex>`).
    pub images: BTreeMap<String, String>,
    pub package: Package,
    /// The capabilities it provides and requires, by name (decision 0002):
    /// a platform version's packages apply in their order, a module after
    /// those that provide what it requires. Optional; none when absent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
}

/// A module's package in the release bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    /// Its key, under `packages/`.
    pub key: String,
    /// Its SHA-256, 64 lowercase hex.
    pub sha256: String,
}

impl Index {
    /// Parse and validate an index's bytes. [`crate::verify`] calls this
    /// once the signature holds; never act on an index parsed without it.
    pub fn parse(bytes: &[u8]) -> Result<Self, IndexError> {
        #[derive(Deserialize)]
        struct Head {
            format: u32,
        }
        let head: Head =
            serde_json::from_slice(bytes).map_err(|e| IndexError::Malformed(e.to_string()))?;
        if head.format != FORMAT {
            return Err(IndexError::UnsupportedFormat(head.format));
        }
        let index: Index =
            serde_json::from_slice(bytes).map_err(|e| IndexError::Malformed(e.to_string()))?;
        index.validate()?;
        Ok(index)
    }

    /// Refuse an index older than the last one accepted. The same sequence
    /// is accepted: it is the same publication read again.
    pub fn check_not_older(&self, last_seen: Option<u64>) -> Result<(), IndexError> {
        match last_seen {
            Some(seen) if self.sequence < seen => Err(IndexError::Replay {
                seen,
                got: self.sequence,
            }),
            _ => Ok(()),
        }
    }

    fn validate(&self) -> Result<(), IndexError> {
        let mut seen = BTreeSet::new();
        for v in &self.versions {
            if !seen.insert(&v.version) {
                return Err(invalid(format!("version {} is listed twice", v.version)));
            }
            v.validate()?;
        }
        Ok(())
    }
}

impl PlatformVersion {
    fn validate(&self) -> Result<(), IndexError> {
        let at = &self.version;
        if self.modules.is_empty() {
            return Err(invalid(format!("{at}: no modules")));
        }
        if self.rollout.percent > 100 {
            return Err(invalid(format!("{at}: rollout over 100 %")));
        }
        if let Some(p) = self.rollout.pilots.iter().find(|p| !is_sha256(p)) {
            return Err(invalid(format!("{at}: pilot {p:?} is not a SHA-256")));
        }
        for (name, module) in &self.modules {
            if RESERVED_MODULE_NAMES.contains(&name.as_str()) {
                return Err(invalid(format!(
                    "{at}: the module name {name:?} is reserved for the agent's helper images"
                )));
            }
            module.validate(&format!("{at}, {name}"))?;
        }
        if let Some(agent) = &self.agent {
            agent.validate(&format!("{at}, agent"))?;
        }
        Ok(())
    }
}

impl Agent {
    fn validate(&self, at: &str) -> Result<(), IndexError> {
        if self.binaries.is_empty() {
            return Err(invalid(format!("{at}: no binaries")));
        }
        for (arch, b) in &self.binaries {
            let named = !arch.is_empty()
                && arch
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if !named {
                return Err(invalid(format!("{at}: architecture {arch:?}")));
            }
            if !b.key.starts_with("agents/") || b.key.split('/').any(|s| s.is_empty() || s == "..")
            {
                return Err(invalid(format!("{at}, {arch}: key {:?}", b.key)));
            }
            if !is_sha256(&b.sha256) {
                return Err(invalid(format!("{at}, {arch}: SHA-256")));
            }
        }
        Ok(())
    }
}

impl Module {
    fn validate(&self, at: &str) -> Result<(), IndexError> {
        if self.images.is_empty() {
            return Err(invalid(format!("{at}: no images")));
        }
        for (name, image) in &self.images {
            let pinned = image
                .split_once("@sha256:")
                .is_some_and(|(repo, digest)| !repo.is_empty() && is_sha256(digest));
            if !pinned {
                return Err(invalid(format!(
                    "{at}: image {name} is not pinned by digest"
                )));
            }
        }
        let key = &self.package.key;
        if !key.starts_with("packages/") || key.split('/').any(|s| s.is_empty() || s == "..") {
            return Err(invalid(format!("{at}: package key {key:?}")));
        }
        if !is_sha256(&self.package.sha256) {
            return Err(invalid(format!("{at}: package SHA-256")));
        }
        for (field, names) in [("provides", &self.provides), ("requires", &self.requires)] {
            let mut seen = BTreeSet::new();
            if let Some(n) = names
                .iter()
                .find(|n| n.trim().is_empty() || !seen.insert(*n))
            {
                return Err(invalid(format!("{at}: {field} {n:?} is empty or twice")));
            }
        }
        Ok(())
    }
}

/// Names no module may take: ECR's `<project>/tools/*` holds the images
/// the agent itself runs (decision 0002).
pub const RESERVED_MODULE_NAMES: &[&str] = &["tools"];

/// 64 lowercase hex characters.
pub(crate) fn is_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn invalid(message: String) -> IndexError {
    IndexError::Invalid(message)
}
