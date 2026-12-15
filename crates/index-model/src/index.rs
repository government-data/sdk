//! The index's model and the rules every index must keep.

use std::collections::{BTreeMap, BTreeSet};

use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

use crate::IndexError;

/// The only index format this crate reads. A field that restricts who may
/// take a version comes with a new format, so an older agent refuses the
/// index rather than ignoring the restriction. An optional field that does
/// not (a module's `provides` and `requires`, which order its packages) is
/// added within the format: an older agent ignores it. So are a version's
/// `withdrawn` and `supported_until` (decision 0029): a withdrawn version is
/// always `paused` as well, which every agent already honours, so an older
/// agent never takes it either; the new fields only add what a newer agent
/// tells its installation. So is the index's `moved_to` (decision 0032): an
/// older agent ignores it and keeps reading this origin, which the publisher
/// keeps serving until every installation has moved. So is its generic form
/// `moved_to_origin` (decision 0033): an agent of decision 0032 ignores it
/// (its `moved_to` stays absent when the new origin is not of the AWS form,
/// which it could not follow), an agent of 0033 prefers it. It is checked
/// where it is acted on (the agent's probe, `qsdk origin move`), not here:
/// an authentication kind a later SDK adds must not make an agent refuse
/// the whole index.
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
    /// The release origin moved (decision 0032): where an installation
    /// reads its index, packages and images from now on. Signed with the
    /// rest of the index by the key the installation trusts, so the new
    /// origin and its announced key are as trusted as this index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<Origin>,
    /// The move in its generic form (decision 0033): any store, any
    /// registry. Preferred to `moved_to` when both are there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to_origin: Option<crate::ReleaseOrigin>,
}

/// A release origin (decision 0032): the release bucket, its region and
/// the IAM Roles Anywhere names an installation trades its enrolment
/// certificate with there. The registry is the account's ECR in that
/// region (the role's account), as at the first origin; the KMS key that
/// signs is the publisher's alone: an installation knows only its public
/// key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub region: String,
    pub bucket: String,
    pub trust_anchor_arn: String,
    pub profile_arn: String,
    pub role_arn: String,
    /// The index public key of the new origin (PEM), when it signs with
    /// another key; none: the same key. Announced inside an index the
    /// current key signed, it is a key rotation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_key: Option<String>,
    /// When the move was announced (RFC 3339): for people.
    #[serde(default)]
    pub at: String,
    /// Why, in words an administrator reads.
    #[serde(default)]
    pub note: String,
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
    /// Withdrawn from the channel (decision 0029): never offered again, its
    /// number never published again, and an installation running it is told
    /// so and offered the newest version it may take. Always with `paused`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawn: Option<Withdrawal>,
    /// The last day (UTC, `YYYY-MM-DD`) the version is supported; from the
    /// next day an installation running it is told it is unsupported. Not a
    /// restriction: it is still offered as a step to a newer one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supported_until: Option<String>,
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

/// Why and when a version was withdrawn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Withdrawal {
    /// When (RFC 3339): for people, not for decisions.
    pub at: String,
    /// Why, in words an administrator reads on the Updates page.
    #[serde(default)]
    pub reason: String,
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
        if let Some(origin) = &self.moved_to {
            origin
                .validate()
                .map_err(|e| invalid(format!("moved_to: {e}")))?;
        }
        Ok(())
    }
}

impl Index {
    /// The move this index announces, generic: `moved_to_origin`, else
    /// `moved_to` in its generic form.
    pub fn announced_move(&self) -> Option<crate::ReleaseOrigin> {
        self.moved_to_origin.clone().or_else(|| {
            self.moved_to
                .as_ref()
                .map(crate::ReleaseOrigin::from_legacy)
        })
    }
}

impl Origin {
    /// The values an agent could not use, refused before it acts on them:
    /// a region and bucket name of their characters, the ARNs of their
    /// service, a key that is a P-256 public key.
    pub fn validate(&self) -> Result<(), String> {
        let region_ok = !self.region.is_empty()
            && self
                .region
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !region_ok {
            return Err(format!("region {:?} is not a region", self.region));
        }
        let bucket_char =
            |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.';
        if self.bucket.len() < 3 || self.bucket.len() > 63 || !self.bucket.chars().all(bucket_char)
        {
            return Err(format!("bucket {:?} is not a bucket name", self.bucket));
        }
        for (name, arn, service) in [
            ("trust_anchor_arn", &self.trust_anchor_arn, "rolesanywhere"),
            ("profile_arn", &self.profile_arn, "rolesanywhere"),
            ("role_arn", &self.role_arn, "iam"),
        ] {
            let prefix = format!("arn:aws:{service}:");
            if !arn.starts_with(&prefix) || arn.chars().any(char::is_whitespace) {
                return Err(format!("{name} is not an {service} ARN"));
            }
        }
        if let Some(pem) = &self.index_key {
            crate::IndexKey::from_public_key_pem(pem).map_err(|e| format!("index_key: {e}"))?;
        }
        Ok(())
    }

    /// The same place: bucket, region and the three ARNs (the key, the
    /// time and the note aside).
    pub fn same_place(&self, other: &Origin) -> bool {
        self.region == other.region
            && self.bucket == other.bucket
            && self.trust_anchor_arn == other.trust_anchor_arn
            && self.profile_arn == other.profile_arn
            && self.role_arn == other.role_arn
    }

    /// The registry's account: the role's (`arn:aws:iam::<account>:role/…`).
    pub fn account(&self) -> &str {
        self.role_arn.split(':').nth(4).unwrap_or_default()
    }

    /// A short fingerprint of the record (SHA-256 of its JSON, 16 hex
    /// digits): the move's name in logs, files and on the Updates page.
    pub fn fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        let json = serde_json::to_vec(self).unwrap_or_default();
        hex::encode(Sha256::digest(json))[..16].to_string()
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
        if self.withdrawn.is_some() && !self.paused {
            return Err(invalid(format!(
                "{at}: withdrawn but not paused (an older agent would still take it)"
            )));
        }
        if let Some(d) = self.supported_until.as_deref().filter(|d| !is_date(d)) {
            return Err(invalid(format!(
                "{at}: supported_until {d:?} is not YYYY-MM-DD"
            )));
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

/// `YYYY-MM-DD`, a day that exists (leap years counted).
pub fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let num = |r: std::ops::Range<usize>| -> Option<u32> {
        let part = &s[r];
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    };
    let (Some(y), Some(m), Some(d)) = (num(0..4), num(5..7), num(8..10)) else {
        return false;
    };
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&d)
}

fn invalid(message: String) -> IndexError {
    IndexError::Invalid(message)
}
