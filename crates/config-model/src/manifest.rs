//! `configuration.yaml`, format 1 (decision 0024, point 2): what a release
//! is and every file it carries, with its SHA-256.
//!
//! ```yaml
//! format: 1
//! repository: owner/name
//! version: 0.1.0
//! source_tag: v0.1.0
//! source_commit: 0123…
//! platform: ">=0.1.0, <0.2.0"
//! files:
//!   - path: catalog/datasets/clients.yaml
//!     sha256: 0123…
//! ```

use semver::{Version, VersionReq};
use serde::Deserialize;

use crate::paths::{classify, Kind};
use crate::sums::is_sha256;
use crate::Refusal;

/// The manifest's file name, at the archive's root.
pub const MANIFEST: &str = "configuration.yaml";
/// The format this version reads and writes.
pub const FORMAT: u32 = 1;

/// A file of the release and its SHA-256 (lowercase hex).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileHash {
    pub path: String,
    pub sha256: String,
}

/// A release's `configuration.yaml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The entity's repository, `owner/name`.
    pub repository: String,
    pub version: Version,
    /// `v<version>`.
    pub source_tag: String,
    /// The tagged commit, hex.
    pub source_commit: String,
    /// The platform versions the release was checked against.
    pub platform: VersionReq,
    /// Every file but the manifest, sorted by path.
    pub files: Vec<FileHash>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    format: u32,
    repository: String,
    version: String,
    source_tag: String,
    source_commit: String,
    platform: String,
    files: Vec<FileHash>,
}

impl Manifest {
    /// Reads and checks `configuration.yaml`.
    pub fn parse(text: &str) -> Result<Self, Refusal> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        let bad = |e: &dyn std::fmt::Display| Refusal::Malformed(e.to_string());
        let format: Format = serde_saphyr::from_str(text).map_err(|e| bad(&e))?;
        if format.format != FORMAT {
            return Err(Refusal::UnsupportedFormat(format.format));
        }
        let raw: Raw = serde_saphyr::from_str(text).map_err(|e| bad(&e))?;
        if raw.format != format.format {
            return Err(Refusal::Malformed("format read twice differently".into()));
        }
        let manifest = Self {
            repository: raw.repository,
            version: Version::parse(&raw.version).map_err(|e| bad(&e))?,
            source_tag: raw.source_tag,
            source_commit: raw.source_commit,
            platform: VersionReq::parse(&raw.platform).map_err(|e| bad(&e))?,
            files: raw.files,
        };
        manifest.check()?;
        Ok(manifest)
    }

    /// The rules every manifest keeps: a repository `owner/name`, a tag
    /// that is `v<version>`, a commit in hex, the files allowed, sorted,
    /// once each, with a SHA-256.
    pub fn check(&self) -> Result<(), Refusal> {
        let bad = |why: String| Err(Refusal::Malformed(why));
        if !valid_repository(&self.repository) {
            return bad(format!(
                "repository {:?} is not owner/name",
                self.repository
            ));
        }
        if self.source_tag != format!("v{}", self.version) {
            return bad(format!(
                "source_tag {:?} is not v{}",
                self.source_tag, self.version
            ));
        }
        let commit = &self.source_commit;
        if !matches!(commit.len(), 40 | 64) || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
            return bad(format!("source_commit {commit:?} is not a commit hash"));
        }
        for pair in self.files.windows(2) {
            if pair[0].path >= pair[1].path {
                return bad(format!("files not sorted, or twice: {}", pair[1].path));
            }
        }
        for f in &self.files {
            if classify(&f.path)? == Kind::Manifest {
                return bad("files lists configuration.yaml".into());
            }
            if !is_sha256(&f.sha256) || f.sha256.chars().any(|c| c.is_ascii_uppercase()) {
                return bad(format!("{}: sha256 is not lowercase hex", f.path));
            }
        }
        Ok(())
    }

    /// The manifest as YAML, always the same text for the same values.
    pub fn render(&self) -> String {
        let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        let mut out = format!(
            "format: {FORMAT}\nrepository: {}\nversion: {}\nsource_tag: {}\n\
             source_commit: {}\nplatform: {}\nfiles:\n",
            q(&self.repository),
            q(&self.version.to_string()),
            q(&self.source_tag),
            q(&self.source_commit),
            q(&self.platform.to_string()),
        );
        if self.files.is_empty() {
            out = out.replace("files:\n", "files: []\n");
        }
        for f in &self.files {
            out.push_str(&format!(
                "  - path: {}\n    sha256: {}\n",
                q(&f.path),
                f.sha256
            ));
        }
        out
    }
}

/// `owner/name`, each a GitHub-like name.
fn valid_repository(repository: &str) -> bool {
    let ok = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    matches!(repository.split_once('/'), Some((o, n)) if ok(o) && ok(n))
}
