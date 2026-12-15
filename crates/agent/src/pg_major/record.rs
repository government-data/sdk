//! `/var/lib/government-data/updater/postgres.json`: which Docker volume holds
//! the data of which PostgreSQL major, which one is in use, the ones kept
//! to go back to, and how the last upgrade ended (sdk decision 0030).
//!
//! No file: no upgrade ever happened, the volume in use is Compose's
//! default (`<module>_<volume>`) and the `.env` names none.

use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// A volume holding a major's data directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vol {
    pub volume: String,
    pub major: u32,
    /// The image that ran it (pinned by digest).
    pub image: String,
    /// Since when it is in use (`active`), kept (`kept`) or left
    /// (`stale`).
    pub since: DateTime<Utc>,
}

/// How the last upgrade ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// Checked and switched to the new volume.
    Switched,
    /// Not switched: the data stayed where it was.
    Failed,
    /// Switched, then the update went back and the old volume is in use
    /// again.
    WentBack,
}

/// The last upgrade, for the update's outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    /// The platform version whose update made it.
    pub version: String,
    pub from: Vol,
    pub to: Vol,
    pub ended: Ended,
    /// What it did (switched) or why it failed.
    pub detail: String,
    pub at: DateTime<Utc>,
}

/// The record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The volume in use (none: Compose's default, major unknown).
    #[serde(default)]
    pub active: Option<Vol>,
    /// Older majors' volumes kept untouched, to go back to.
    #[serde(default)]
    pub kept: Vec<Vol>,
    /// Newer majors' volumes left when the update went back (what was
    /// written on them since the switch is not in use).
    #[serde(default)]
    pub stale: Vec<Vol>,
    /// The volume an upgrade is building now: removed when the next
    /// attempt starts if an attempt was cut short.
    #[serde(default)]
    pub building: Option<String>,
    #[serde(default)]
    pub last: Option<Last>,
}

impl Record {
    /// The record at `path`; the default when there is none.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Whether a file was ever written.
    pub fn exists(path: &Path) -> bool {
        path.is_file()
    }

    /// Written whole (a temporary file, synced, renamed), `0600`.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        write_whole(path, &json)
    }

    /// Every volume the record names but the active one: what
    /// `qd postgres drop-old` may remove.
    pub fn old(&self) -> impl Iterator<Item = &Vol> {
        self.kept.iter().chain(self.stale.iter())
    }
}

/// `bytes` written to `path` whole, `0600`.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let partial = path.with_extension("partial");
    let write = || -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::remove_file(&partial);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&partial)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&partial, path)
    };
    write().map_err(|e| format!("{}: {e}", path.display()))
}

/// The `.env` at `path` with `variable` set to `value` (its line replaced,
/// or added at the end), or removed with `None`; the other lines as they
/// were.
pub(crate) fn set_env(path: &Path, variable: &str, value: Option<&str>) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| {
            !l.trim_start()
                .strip_prefix(variable)
                .is_some_and(|r| r.starts_with('='))
        })
        .map(str::to_string)
        .collect();
    if let Some(v) = value {
        lines.push(format!("{variable}={v}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    write_whole(path, out.as_bytes())
}

/// The value of `variable` in the `.env` at `path`, if it has one.
pub(crate) fn env_value(path: &Path, variable: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|l| {
        l.trim_start()
            .strip_prefix(variable)
            .and_then(|r| r.strip_prefix('='))
            .map(|v| v.trim().trim_matches('"').to_string())
    })
}
