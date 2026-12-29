//! The configuration's state file (`configuration/state.json`), written
//! before each step that changes something (decision 0024, point 6).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Where a release is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigPhase {
    /// Kept and verified, not yet sent to the core.
    Received,
    /// Sent to the core; what it made of it not read yet.
    Submitted,
    /// A draft waiting for a steward's approval.
    Approved,
    /// On `main`: the dashboards next.
    Dashboards,
    /// Applied, dashboards included (or skipped).
    Done,
    /// Refused by the core (its compile check, its lint, its repository).
    Refused,
    /// A newer release took its place before it was approved.
    Superseded,
    /// Its draft was discarded by a steward.
    Discarded,
    /// Loaded in stages from Settings (core decision 0114): followed at
    /// each round for its dashboards; it holds nothing.
    Staged,
}

impl ConfigPhase {
    /// Whether the release still has steps to take.
    pub fn open(self) -> bool {
        matches!(
            self,
            Self::Received | Self::Submitted | Self::Approved | Self::Dashboards | Self::Staged
        )
    }

    /// Whether the update engine must wait: from `received` to `done`,
    /// except while a steward's approval is awaited.
    pub fn holds_engine(self) -> bool {
        matches!(self, Self::Received | Self::Submitted | Self::Dashboards)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::Submitted => "submitted",
            Self::Approved => "approved",
            Self::Dashboards => "dashboards",
            Self::Done => "done",
            Self::Refused => "refused",
            Self::Superseded => "superseded",
            Self::Discarded => "discarded",
            Self::Staged => "staged",
        }
    }
}

/// What the dashboards' step did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Dashboards {
    /// No module provides `dashboards`.
    Skipped,
    /// Imported by the module that provides them.
    Imported {
        module: String,
        /// The dashboards', charts' and datasets' UUIDs imported.
        uuids: Vec<String>,
    },
}

/// The release being applied, or the last one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Current {
    pub version: String,
    pub sha256: String,
    pub repository: String,
    pub source_tag: String,
    pub source_commit: String,
    /// The local user who ran `qd config apply`.
    pub operator: String,
    pub phase: ConfigPhase,
    /// The core's reason, for a refusal.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// `main`'s commit once applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboards: Option<Dashboards>,
    /// Whether the core was told what the dashboards' step did.
    #[serde(default)]
    pub reported: bool,
    /// Sent to be loaded in stages (core decision 0114).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub staged: bool,
    /// A staged release: the last dashboards' request taken on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboards_request: Option<String>,
}

/// The whole file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Current>,
    /// Every version received, with its archive's SHA-256: the same version
    /// with other bytes is refused.
    #[serde(default)]
    pub received: BTreeMap<String, String>,
}

impl ConfigState {
    /// The file, or an empty state when there is none.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Written whole: a new file renamed over the old one.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let what = |e: std::io::Error| format!("{}: {e}", path.display());
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(what)?;
        }
        let tmp = path.with_extension("json.new");
        let body = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, body).map_err(what)?;
        std::fs::rename(&tmp, path).map_err(what)
    }

    /// Whether the update engine must wait for the configuration.
    pub fn holds_engine(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|c| c.phase.holds_engine())
    }
}
