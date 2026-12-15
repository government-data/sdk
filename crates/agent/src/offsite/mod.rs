//! Off-host copies of the installation's backups (decision 0034).
//!
//! A backup (`/var/lib/government-data/backups/<time>/`, [`crate::postgres`])
//! lives on the master; a lost master takes it along. When the
//! administrator names a target (`qd backup remote set`), the agent copies
//! every whole backup, sealed with a key it holds, to an S3-compatible
//! bucket, keeps there as many as the retention says, and takes a backup
//! of its own every `every_hours` when no update did. On another server,
//! with the same target and the key, `qd restore --from-remote NAME` puts
//! the copy back.
//!
//! The target and its access key are the agent's, in
//! `/etc/government-data/offsite/target.toml` (`0600`), not the core's
//! Settings: the copy must be readable when the core is gone (that is
//! when it is needed), the core's database is what the copy holds, and the
//! access key never crosses the web, the network or the database. The key
//! is `/etc/government-data/offsite/backup.key` (`0600`): the administrator
//! keeps its text off the server (`qd backup key show`), and gives it to
//! the new server (`qd backup key import`).
//!
//! ```toml
//! bucket = "entity-government-data-backups"
//! prefix = "government-data"            # under it, one folder per backup
//! region = "us-east-1"
//! endpoint = "https://s3.example:9000"   # optional: any S3-compatible
//!                                    # service, path style; none: AWS
//! access_key_id = "…"
//! secret_access_key = "…"
//! keep = 14                          # whole copies kept (0: no limit)
//! keep_days = 30                     # days a copy is kept (0: no limit)
//! every_hours = 24                   # a backup of its own (0: never)
//! warn_after_hours = 36              # qd doctor: newest copy older
//! ```

pub mod cli;
pub mod copy;
pub mod crypt;
mod doctor;
pub mod kit;
pub mod lake;
pub mod remote_restore;
pub mod retention;
pub mod store;
mod target;

pub use doctor::{doctor, doctor_with, Open};
pub use target::{write_secret, Target};

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::paths::Paths;
use crypt::BackupKey;
use store::Store;

/// Where the target and the key are: `/etc/government-data/offsite/`.
pub fn config_dir(paths: &Paths) -> PathBuf {
    paths.config_dir().join("offsite")
}

pub fn target_file(paths: &Paths) -> PathBuf {
    config_dir(paths).join("target.toml")
}

/// The lake's target, which the agent writes itself (decision 0034).
pub fn lake_file(paths: &Paths) -> PathBuf {
    config_dir(paths).join("lake.toml")
}

/// Which target: the installation's lake (made by the agent, decision
/// 0034) or one the administrator named (`qd backup remote set`, decision
/// 0034). Each has its file and its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Lake,
    Remote,
}

impl Which {
    pub fn file(self, paths: &Paths) -> PathBuf {
        match self {
            Which::Lake => lake_file(paths),
            Which::Remote => target_file(paths),
        }
    }

    pub fn state_file(self, paths: &Paths) -> PathBuf {
        match self {
            Which::Lake => paths.data_dir().join("offsite/state-lake.json"),
            Which::Remote => state_file(paths),
        }
    }

    /// As people read it, and as `--from` takes it.
    pub fn name(self) -> &'static str {
        match self {
            Which::Lake => "lake",
            Which::Remote => "remote",
        }
    }

    pub fn parse(word: &str) -> Result<Self, String> {
        match word {
            "lake" => Ok(Which::Lake),
            "remote" => Ok(Which::Remote),
            _ => Err(format!("{word:?}: lake or remote")),
        }
    }

    pub fn load(self, paths: &Paths) -> Result<Option<Target>, String> {
        Target::load_file(&self.file(paths))
    }
}

/// Every target there is, the lake first; one that does not read is
/// logged and left out.
pub fn targets(paths: &Paths) -> Vec<(Which, Target)> {
    let mut out = Vec::new();
    for which in [Which::Lake, Which::Remote] {
        match which.load(paths) {
            Ok(Some(t)) => out.push((which, t)),
            Ok(None) => {}
            Err(err) => {
                tracing::warn!("the {} backups' target cannot be read: {err}", which.name())
            }
        }
    }
    out
}

/// The target restores read from: `from`, or the lake's when there is
/// one, else the one named.
pub fn restore_target(paths: &Paths, from: Option<Which>) -> Result<(Which, Target), String> {
    let order = match from {
        Some(w) => vec![w],
        None => vec![Which::Lake, Which::Remote],
    };
    for which in order {
        if let Some(t) = which.load(paths)? {
            return Ok((which, t));
        }
    }
    Err(match from {
        Some(w) => format!("no {} target ({})", w.name(), w.file(paths).display()),
        None => {
            "no target: a recovery kit (qd backup kit import FILE) or qd backup remote set".into()
        }
    })
}

pub fn key_file(paths: &Paths) -> PathBuf {
    config_dir(paths).join("backup.key")
}

/// The keys `backup key import --replace` and `backup kit import
/// --replace` kept beside the key (`backup.key.<id>`), newest first; a
/// file that is not a key, or not the one its name says, left out.
pub fn kept_keys(paths: &Paths) -> Vec<BackupKey> {
    let dir = config_dir(paths);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut kept: Vec<(std::time::SystemTime, BackupKey)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_prefix("backup.key.")?;
            let key = BackupKey::load(&e.path()).ok()?;
            if key.id() != id {
                return None;
            }
            let at = e.metadata().and_then(|m| m.modified()).ok()?;
            Some((at, key))
        })
        .collect();
    kept.sort_by_key(|k| std::cmp::Reverse(k.0));
    kept.into_iter().map(|(_, k)| k).collect()
}

/// What the agent remembers of its copies.
pub fn state_file(paths: &Paths) -> PathBuf {
    paths.data_dir().join("offsite/state.json")
}

/// Left by `qd backup` while the service runs: it takes one at its next
/// round.
pub fn request_file(paths: &Paths) -> PathBuf {
    paths.data_dir().join("offsite/backup-requested")
}

/// What the agent remembers of its copies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Each local backup copied whole, and when.
    #[serde(default)]
    pub copied: BTreeMap<String, DateTime<Utc>>,
    /// Each local backup whose copy the retention removed (not copied
    /// again: `qd backup status` says so).
    #[serde(default)]
    pub removed: std::collections::BTreeSet<String>,
    /// The last time the target answered, and the last failure.
    #[serde(default)]
    pub reached: Option<DateTime<Utc>>,
    #[serde(default)]
    pub failed: Option<Failure>,
    /// When `qd backup key show` last printed the key.
    #[serde(default)]
    pub key_shown: Option<DateTime<Utc>>,
    /// The last recovery kit written (`qd backup kit`).
    #[serde(default)]
    pub kit: Option<kit::Exported>,
    /// The lake's target: when the core was last asked for it.
    #[serde(default)]
    pub refreshed: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub at: DateTime<Utc>,
    pub why: String,
}

impl State {
    /// The general state (the key, the kit) and the named target's.
    pub fn load(paths: &Paths) -> Self {
        Self::load_for(paths, Which::Remote)
    }

    pub fn save(&self, paths: &Paths) -> Result<(), String> {
        self.save_for(paths, Which::Remote)
    }

    pub fn load_for(paths: &Paths, which: Which) -> Self {
        std::fs::read(which.state_file(paths))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save_for(&self, paths: &Paths, which: Which) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        write_secret(&which.state_file(paths), &json)
    }
}

/// The key, made when there is none: `(key, made now)`.
pub fn key_or_new(paths: &Paths) -> Result<(BackupKey, bool), String> {
    let file = key_file(paths);
    if file.exists() {
        return BackupKey::load(&file).map(|k| (k, false));
    }
    let k = BackupKey::generate();
    write_secret(&file, format!("{}\n", k.text()).as_bytes())?;
    Ok((k, true))
}

/// The local backups that are whole, oldest first.
pub fn local_backups(paths: &Paths) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(paths.backups_dir())
        .map(|d| {
            d.flatten()
                .filter_map(|e| e.file_name().to_str().map(str::to_string))
                .filter(|n| crate::postgres::is_backup_name(n))
                .filter(|n| paths.backups_dir().join(n).join("databases").is_file())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// Who and what is installed, for a copy's manifest.
pub fn about(paths: &Paths) -> Result<copy::About, String> {
    let installation = crate::config::Config::load(&paths.config_file())
        .map(|c| c.installation)
        .unwrap_or_default();
    let file = paths.installed_record();
    let record: crate::compose::Record = serde_json::from_slice(
        &std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?,
    )
    .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(copy::About {
        installation,
        platform: record.now.version.clone(),
        modules: record
            .now
            .modules
            .iter()
            .map(|(n, m)| (n.clone(), m.version.clone()))
            .collect(),
    })
}

/// Whether the update engine is at rest (nothing it does would meet a
/// backup or a copy): idle, or waiting with a version prepared.
pub fn engine_at_rest(paths: &Paths) -> bool {
    use updater::state::{Phase, State as Engine};
    match Engine::load(&paths.state_file()) {
        Ok(Some(s)) => matches!(s.phase, Phase::Idle | Phase::Prepared { .. }),
        Ok(None) => true,
        Err(_) => false,
    }
}

/// A backup taken now as the engine takes one (the databases, the
/// modules' critical volumes and keys), without the roles' machines'.
pub fn take_backup(paths: &Paths) -> Result<PathBuf, String> {
    use crate::host::Database;
    let config = crate::config::Config::load(&paths.config_file())?;
    let dump = volumes_to_dump(paths, &config);
    crate::postgres::Postgres::new(paths, &config.helper_image()).back_up(&dump)
}

/// The replicated volumes without a replica, which a backup copies; none
/// when the core cannot say (a replicated volume is then left out).
fn volumes_to_dump(paths: &Paths, config: &crate::config::Config) -> Vec<updater::engine::Replica> {
    use updater::engine::ReplicaState;
    let asked = config
        .api
        .as_ref()
        .ok_or_else(|| "no [api]".to_string())
        .and_then(|s| crate::api::UpdaterApi::from_settings(s, paths))
        .and_then(|api| {
            crate::replicas::of_installed(&crate::compose::DockerCompose::new(paths), &api)
        });
    match asked {
        Ok(all) => all
            .into_iter()
            .filter(|r| r.state == ReplicaState::NoReplica)
            .collect(),
        Err(err) => {
            tracing::warn!("whether replicated volumes have a replica is not known ({err}): they are left out of this backup");
            Vec::new()
        }
    }
}

/// Every local whole backup not copied yet copied (newest first), but
/// none the retention would delete at once (past the newest `keep`, or
/// older than `keep_days`), then the retention applied: what was done, one
/// line each.
pub fn sync(
    paths: &Paths,
    target: &Target,
    key: &BackupKey,
    store: &dyn Store,
    state: &mut State,
    now: DateTime<Utc>,
) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let local = local_backups(paths);
    state.copied.retain(|n, _| local.contains(n));
    state.removed.retain(|n| local.contains(n));
    let remote: Vec<String> = retention::remotes(store, &target.prefix)?
        .into_iter()
        .filter(|r| r.whole)
        .map(|r| r.name)
        .collect();
    state.reached = Some(now);
    let about = about(paths)?;
    // The copies at the target among the newest local backups.
    let mut there = 0usize;
    for name in local.iter().rev() {
        if state.copied.contains_key(name) {
            there += 1;
            continue;
        }
        if remote.contains(name) {
            state.copied.insert(name.clone(), now);
            state.removed.remove(name);
            there += 1;
            continue;
        }
        if state.removed.contains(name) {
            continue;
        }
        // A copy the retention keeps no more would be deleted at once: one
        // past the newest `keep` (a first copy to a new target takes only
        // those), or older than `keep_days`.
        let too_many = target.keep > 0 && there >= target.keep;
        let too_old = target.keep_days > 0
            && retention::taken(name)
                .is_some_and(|t| now - t > chrono::Duration::days(i64::from(target.keep_days)));
        if too_many || too_old {
            continue;
        }
        let t = std::time::Instant::now();
        let dir = paths.backups_dir().join(name);
        let c = copy::upload(store, key, &target.prefix, &dir, name, &about, copy::PART)?;
        tracing::info!(
            backup = %name,
            files = c.files,
            bytes = c.bytes,
            objects = c.objects,
            duration_ms = crate::log_tail::millis(t),
            "backup copied off the server"
        );
        lines.push(format!(
            "copied {name}: {} files, {} bytes, to {}",
            c.files,
            c.bytes,
            target.describe()
        ));
        state.copied.insert(name.clone(), Utc::now());
        there += 1;
    }
    for gone in retention::prune(store, &target.prefix, now, target.keep, target.keep_days)? {
        tracing::info!(backup = %gone, "off-host copy removed by retention");
        lines.push(format!("removed {gone} (retention)"));
        if state.copied.remove(&gone).is_some() || local.contains(&gone) {
            state.removed.insert(gone);
        }
    }
    Ok(lines)
}

/// Whether a backup of its own is due: asked for, or none taken for
/// `every_hours` (the smallest of the targets', 0 never).
fn due(paths: &Paths, targets: &[(Which, Target)], now: DateTime<Utc>) -> bool {
    if request_file(paths).exists() {
        return true;
    }
    let Some(every) = targets
        .iter()
        .map(|(_, t)| t.every_hours)
        .filter(|h| *h > 0)
        .min()
    else {
        return false;
    };
    let newest = local_backups(paths)
        .last()
        .and_then(|n| retention::taken(n));
    newest.is_none_or(|t| now - t >= chrono::Duration::hours(i64::from(every)))
}

/// The service's round: the lake's target asked of the core when due
/// ([`lake::refresh`]); nothing without a target; a backup when one is due
/// and the engine is at rest; then each target's copies and retention. A
/// failure is logged and remembered for `qd doctor`; the next round tries
/// again.
pub fn round(paths: &Paths) {
    lake::refresh(paths);
    let targets = targets(paths);
    if targets.is_empty() || !engine_at_rest(paths) {
        return;
    }
    let now = Utc::now();
    let key = match key_or_new(paths) {
        Ok((key, made)) => {
            if made {
                tracing::warn!(
                    key = %key.id(),
                    "a backup key was made: export the recovery kit (qd backup kit) and keep it off this server"
                );
            }
            key
        }
        Err(why) => {
            tracing::warn!("the backup key: {why}");
            return;
        }
    };
    if due(paths, &targets, now) {
        let t = std::time::Instant::now();
        match take_backup(paths) {
            Ok(dir) => {
                let _ = std::fs::remove_file(request_file(paths));
                tracing::info!(
                    backup = %dir.display(),
                    duration_ms = crate::log_tail::millis(t),
                    "a backup of its own taken"
                );
            }
            Err(why) => {
                tracing::warn!("a backup of its own failed: {why}");
                for (which, _) in &targets {
                    let mut state = State::load_for(paths, *which);
                    state.failed = Some(Failure {
                        at: now,
                        why: why.clone(),
                    });
                    let _ = state.save_for(paths, *which);
                }
                return;
            }
        }
    }
    for (which, target) in &targets {
        if *which == Which::Lake && lake::writes_paused(paths) {
            tracing::info!("the backups' copy into the lake waits: the lake's writes pause");
            continue;
        }
        copy_to(paths, *which, target, &key, now);
    }
}

/// Every whole local backup copied to one target, its state kept.
pub fn copy_to(paths: &Paths, which: Which, target: &Target, key: &BackupKey, now: DateTime<Utc>) {
    let mut state = State::load_for(paths, which);
    let done = store::S3::new(target).and_then(|s3| sync(paths, target, key, &s3, &mut state, now));
    match done {
        Ok(_) => state.failed = None,
        Err(why) => {
            tracing::warn!(to = %target.describe(), "the backups' copy failed: {why}");
            state.failed = Some(Failure { at: now, why });
        }
    }
    if let Err(err) = state.save_for(paths, which) {
        tracing::warn!("the backups' copies' state: {err}");
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
