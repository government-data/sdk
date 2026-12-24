//! Applying the new version and verifying that it answers.

use std::path::PathBuf;

use super::{difference, enter, finish, leave_maintenance, outcome, Host, MAINTENANCE};
use crate::state::{OutcomeKind, Phase, Previous, State, Target};

pub(super) fn apply(
    host: &dyn Host,
    s: &mut State,
    target: Target,
    previous: Previous,
    backup: PathBuf,
) -> Result<bool, String> {
    // So maintenance does not expire meanwhile (the API still answers).
    let _ = host.maintenance(
        Some(&format!("updating to {}", target.version)),
        MAINTENANCE,
    );
    // Lines of an earlier attempt are not this one's.
    let _ = host.failure_logs();
    let version = target.version.as_str();
    // Every module in one step, in its order; any failure goes back on all.
    let apply = || -> Result<(), String> {
        for package in &target.packages {
            let t = std::time::Instant::now();
            let new = host.manifest(&package.path)?;
            let remove = difference(previous.manifest_of(&package.module), &new);
            host.put_package(&package.module, &package.path, &remove)?;
            tracing::info!(
                version,
                phase = "applying",
                module = %package.module,
                removed = remove.len(),
                duration_ms = super::millis(t),
                "package put"
            );
        }
        host.put_version(version, &target.modules)?;
        // A new PostgreSQL major before anything starts on it: its own
        // phase in the logs, a failure goes back as a failed start does
        // (the data was never moved).
        let t = std::time::Instant::now();
        match host.upgrade_database(version, &previous.modules, &target.modules) {
            Ok(None) => {}
            Ok(Some(done)) => tracing::info!(
                version,
                phase = "upgrading_database",
                duration_ms = super::millis(t),
                "{done}"
            ),
            Err(e) => {
                tracing::warn!(
                    version,
                    phase = "upgrading_database",
                    duration_ms = super::millis(t),
                    cause = %e,
                    "the database's upgrade failed"
                );
                return Err(format!("the database's upgrade failed: {e}"));
            }
        }
        // Each new package's needs before anything starts: a failure goes
        // back as a failed start does.
        for package in &target.packages {
            let t = std::time::Instant::now();
            host.provision(&package.module)
                .map_err(|e| format!("{}: {e}", package.module))?;
            tracing::info!(
                version,
                phase = "applying",
                module = %package.module,
                duration_ms = super::millis(t),
                "provisioned"
            );
        }
        let t = std::time::Instant::now();
        let started = host.start();
        tracing::info!(
            version,
            phase = "applying",
            duration_ms = super::millis(t),
            ok = started.is_ok(),
            "modules started"
        );
        started
    };
    match apply() {
        Ok(()) => enter(
            host,
            s,
            Phase::Verifying {
                target,
                previous,
                backup,
            },
        ),
        Err(reason) => enter(
            host,
            s,
            Phase::RollingBack {
                target,
                previous,
                backup,
                reason: format!("could not apply: {reason}"),
            },
        ),
    }
}

/// The version government-data answers once `target` is up.
fn core_version(target: &Target) -> &str {
    crate::state::core_version(&target.version, &target.modules)
}

/// How long the joined machines are waited for, by the policy.
pub(super) fn machines_timeout(host: &dyn Host) -> std::time::Duration {
    std::time::Duration::from_secs(host.orders().policy.machines_timeout_secs)
}

pub(super) fn verify(
    host: &dyn Host,
    s: &mut State,
    target: Target,
    previous: Previous,
    backup: PathBuf,
) -> Result<bool, String> {
    let since = s.phase_since.unwrap_or_else(|| host.now());
    let t = std::time::Instant::now();
    let verified = host
        .healthy(Some(core_version(&target)))
        .map_err(|e| format!("the new version did not answer: {e}"))
        .inspect(|()| {
            tracing::info!(
                version = %target.version,
                phase = "verifying",
                duration_ms = super::millis(t),
                "the master's modules are healthy"
            );
        })
        .and_then(|()| {
            // A role not told hands its machines nothing of the module:
            // they would report healthy without it (2026-12-24, the lake
            // removed from its machine while the update said Updated).
            let untold = host.untold_roles();
            if untold.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "the joined machines cannot follow: the core was not told {}",
                    untold.join("; ")
                ))
            }
        })
        .and_then(|()| {
            super::machines::wait_machines(host, s, since, machines_timeout(host))
                .map_err(|e| format!("the joined machines did not follow: {e}"))
        });
    match verified {
        Ok(told) => {
            if let Err(err) = host.install_commands() {
                tracing::warn!("could not install the commands: {err}");
            }
            leave_maintenance(host);
            let o = outcome(
                s,
                OutcomeKind::Updated,
                &target.version,
                with_told(
                    with_note(
                        format!("updated from {} to {}", previous.version, target.version),
                        host.database_note(&target.version),
                    ),
                    &told,
                ),
                host.now(),
            );
            s.installed_version = target.version.clone();
            // The support read was the previous version's: unknown until
            // the cloud is asked again, at the next round.
            s.support = None;
            s.last_check = None;
            s.available = None;
            s.failed.retain(|v| v != &target.version);
            s.phase = Phase::Idle;
            finish(host, s, o)?;
            Ok(false)
        }
        Err(reason) => enter(
            host,
            s,
            Phase::RollingBack {
                target,
                previous,
                backup,
                reason,
            },
        ),
    }
}

/// `detail` with what the machines' wait told, if anything.
pub(super) fn with_told(detail: String, told: &[String]) -> String {
    if told.is_empty() {
        detail
    } else {
        format!("{}. {}.", detail.trim_end_matches('.'), told.join("; "))
    }
}

/// `detail` with the database's note, if any.
pub(super) fn with_note(detail: String, note: Option<String>) -> String {
    match note {
        Some(note) => format!("{}. {}", detail.trim_end_matches('.'), note),
        None => detail,
    }
}
