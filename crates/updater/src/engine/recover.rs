//! When the new version does not work: go back to the previous one on the
//! same database, restore the backup if that fails too, and critical if
//! nothing works.

use std::path::PathBuf;

use super::{advance, difference, enter, finish, leave_maintenance, outcome, Host, Who};
use crate::state::{OutcomeKind, Phase, Previous, State, Target};

fn mark_failed(s: &mut State, version: &str) {
    if !s.failed.iter().any(|v| v == version) {
        s.failed.push(version.into());
    }
}

/// Every module back to its previous package and the previous version
/// put, without starting anything. The packages are put in the update's
/// order (a module after those it requires), the order the modules then
/// start in: the saved ones are listed by name, and a module started before
/// what it needs (Superset's init before Trino) may not come up in time.
fn put_previous(host: &dyn Host, target: &Target, previous: &Previous) -> Result<(), String> {
    let at = |module: &str| {
        target
            .packages
            .iter()
            .position(|p| p.module == module)
            .unwrap_or(usize::MAX)
    };
    let mut saved_in_order: Vec<_> = previous.packages.iter().collect();
    saved_in_order.sort_by_key(|saved| at(&saved.module));
    for saved in saved_in_order {
        // What the new one brought and the previous one did not have.
        let new = target
            .packages
            .iter()
            .find(|p| p.module == saved.module)
            .and_then(|p| host.manifest(&p.path).ok())
            .unwrap_or_default();
        let remove = difference(&new, &saved.manifest);
        let t = std::time::Instant::now();
        host.put_package(&saved.module, &saved.path, &remove)?;
        tracing::info!(
            version = %previous.version,
            module = %saved.module,
            duration_ms = super::millis(t),
            "previous package put back"
        );
    }
    host.put_version(&previous.version, &previous.modules)
}

pub(super) fn roll_back(
    host: &dyn Host,
    s: &mut State,
    target: Target,
    previous: Previous,
    backup: PathBuf,
    reason: String,
) -> Result<bool, String> {
    tracing::warn!(version = %target.version, "{reason}: going back to {}", previous.version);
    // Every module back to its previous package. A module only the new
    // version has keeps its files (a removed module keeps its data); it is
    // not among the previous version's modules, so it is not put.
    let go_back = || -> Result<(), String> {
        put_previous(host, &target, &previous)?;
        let t = std::time::Instant::now();
        host.start()?;
        tracing::info!(
            version = %previous.version,
            phase = "rolling_back",
            duration_ms = super::millis(t),
            "previous version's modules started"
        );
        let t = std::time::Instant::now();
        host.healthy(None)?;
        tracing::info!(
            version = %previous.version,
            phase = "rolling_back",
            duration_ms = super::millis(t),
            "previous version's modules healthy"
        );
        Ok(())
    };
    match go_back() {
        Ok(()) => {
            // The joined machines follow back: waited for as after
            // applying, only told (it is back on the master either way).
            let since = s.phase_since.unwrap_or_else(|| host.now());
            let timeout = super::apply::machines_timeout(host);
            let told = match super::machines::wait_machines(host, s, since, timeout) {
                Ok(told) => told,
                Err(e) => vec![format!("the joined machines did not all follow back: {e}")],
            };
            leave_maintenance(host);
            mark_failed(s, &target.version);
            s.phase = Phase::Idle;
            let o = outcome(
                s,
                OutcomeKind::RolledBack,
                &target.version,
                super::apply::with_told(
                    match host.database_note(&target.version) {
                        // The database went back to its volume of before
                        // the upgrade: the note says what that means.
                        Some(note) => {
                            format!("{reason}. It went back to {}. {note}", previous.version)
                        }
                        None => format!(
                            "{reason}. It went back to {} on the same database; nothing was lost.",
                            previous.version
                        ),
                    },
                    &told,
                ),
                host.now(),
            );
            finish(host, s, o)?;
            Ok(false)
        }
        Err(other) => enter(
            host,
            s,
            Phase::Restoring {
                target,
                previous,
                backup,
                reason: format!("{reason}; the previous one did not answer either ({other})"),
            },
        ),
    }
}

pub(super) fn restore(
    host: &dyn Host,
    s: &mut State,
    target: Target,
    previous: Previous,
    backup: PathBuf,
    reason: String,
) -> Result<bool, String> {
    tracing::warn!("{reason}: restoring backup {}", backup.display());
    let mut restore = || -> Result<(), String> {
        let t = std::time::Instant::now();
        host.restore_database(&backup)?;
        tracing::info!(
            version = %previous.version,
            phase = "restoring",
            backup = %backup.display(),
            duration_ms = super::millis(t),
            "backup restored"
        );
        // Then the lake, before any module that writes to it starts: the
        // core alone, on its restored database (taken once the copy was
        // apart, so it records it), has the copy take the lake back.
        super::lake::revert(host, s)?;
        let t = std::time::Instant::now();
        host.start()?;
        host.healthy(None)?;
        tracing::info!(
            version = %previous.version,
            phase = "restoring",
            duration_ms = super::millis(t),
            "previous version's modules started and healthy"
        );
        Ok(())
    };
    match restore() {
        Ok(()) => {
            leave_maintenance(host);
            mark_failed(s, &target.version);
            s.phase = Phase::Idle;
            let o = outcome(
                s,
                OutcomeKind::Restored,
                &target.version,
                format!(
                    "{reason}. The backup taken before updating ({}) was restored and {} is back.",
                    backup.display(),
                    previous.version
                ),
                host.now(),
            );
            finish(host, s, o)?;
            Ok(false)
        }
        Err(other) => {
            let detail = format!(
                "{reason}; restoring the backup did not work either ({other}). Backup: {}",
                backup.display()
            );
            let o = outcome(
                s,
                OutcomeKind::Critical,
                &target.version,
                detail.clone(),
                host.now(),
            );
            s.phase = Phase::Critical {
                target,
                previous,
                backup,
                reason: detail,
            };
            finish(host, s, o)?;
            Ok(false)
        }
    }
}

/// A person's way out of critical (`qd restore`), once the cause is
/// fixed: the previous version's packages put again (as going back does),
/// then the backup restored as the engine restores it, the recorded one or
/// `backup`. It ends restored, or critical again with why. Refused in any
/// other phase: nothing is touched.
pub fn retry_restore(
    host: &dyn Host,
    s: &mut State,
    backup: Option<PathBuf>,
) -> Result<(), String> {
    let Phase::Critical {
        target,
        previous,
        backup: recorded,
        ..
    } = s.phase.clone()
    else {
        return Err(format!(
            "nothing to restore: the update engine is {}, not critical",
            s.phase.name()
        ));
    };
    let backup = backup.unwrap_or(recorded);
    tracing::warn!(
        backup = %backup.display(),
        version = %previous.version,
        "a person retries the restore"
    );
    put_previous(host, &target, &previous)
        .map_err(|e| format!("could not put {} back: {e}", previous.version))?;
    enter(
        host,
        s,
        Phase::Restoring {
            target,
            previous,
            backup,
            reason: "a person retried the restore after it went critical".into(),
        },
    )?;
    advance(host, s, Who::Person)
}
