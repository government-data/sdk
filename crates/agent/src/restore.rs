//! `qd restore [BACKUP]`: the way out of critical for a person on the
//! server. An update whose new version, previous version and backup
//! restore all failed leaves every module stopped and the engine critical;
//! the service does nothing more by itself. Once the cause is fixed, this
//! puts the previous version back and restores the recorded backup (or
//! `BACKUP`, a backup's name under `/var/lib/government-data/backups/` or its
//! path there) as the engine restores it, under the agent's lock (the
//! service stopped), ending restored or critical again with why.

use std::path::{Path, PathBuf};

use updater::state::{Outcome, Phase, State};

use crate::paths::Paths;

/// What a person runs to leave critical, for `qd status` and the logs.
pub const HOW: &str = "systemctl stop government-data-agent && qd restore && \
    systemctl start government-data-agent";

/// The backup `arg` names, a whole one under the installation's backups:
/// its name (`20261209T032257456Z`) or its path there. `None`: the one
/// the engine recorded.
pub fn backup(paths: &Paths, arg: Option<&str>) -> Result<Option<PathBuf>, String> {
    let Some(arg) = arg else { return Ok(None) };
    let backups = paths.backups_dir();
    let named = Path::new(arg);
    let dir = if named.is_absolute() {
        named.to_path_buf()
    } else {
        backups.join(named)
    };
    let inside = |p: &Path| -> Result<PathBuf, String> {
        p.canonicalize()
            .map_err(|e| format!("{}: {e}", p.display()))
    };
    let (dir, root) = (inside(&dir)?, inside(&backups)?);
    if dir.parent() != Some(root.as_path()) {
        return Err(format!(
            "{arg}: not a backup of this installation (one of {})",
            backups.display()
        ));
    }
    if !dir.join("databases").is_file() {
        return Err(format!(
            "{}: not a whole backup (no `databases` list)",
            dir.display()
        ));
    }
    Ok(Some(dir))
}

/// The restore retried with `host`, the state read from and saved to
/// `state_file`: how it ended.
pub fn retry(
    host: &dyn updater::engine::Host,
    state_file: &Path,
    backup: Option<PathBuf>,
) -> Result<Outcome, String> {
    let mut state = State::load(state_file)?.ok_or_else(|| {
        format!(
            "{}: no state file: nothing to restore",
            state_file.display()
        )
    })?;
    updater::engine::retry_restore(host, &mut state, backup)?;
    state
        .last
        .clone()
        .ok_or_else(|| "the restore ended without an outcome".to_string())
}

/// `qd status`'s lines for a critical engine: the backup, why, and the
/// command.
pub fn status_lines(state: &State) -> String {
    let Phase::Critical { backup, .. } = &state.phase else {
        return String::new();
    };
    format!(
        "backup:   {}\n\
         action:   every module is stopped and a person is needed. Once the cause \
         (see `last` and the agent's journal) is fixed: {HOW}\n          \
         (qd restore BACKUP restores another backup of {})\n",
        backup.display(),
        backup
            .parent()
            .map_or_else(String::new, |p| p.display().to_string()),
    )
}

#[cfg(test)]
#[path = "restore_tests.rs"]
mod tests;
