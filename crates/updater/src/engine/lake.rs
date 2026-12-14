//! The lake under DRBD during an update (the user's ruling of
//! 2026-12-13): when another lake machine holds an up-to-date copy, the
//! lake is not dumped; that copy is kept apart (disconnected) from the
//! backup on, as the update's rollback point. When the update ends it
//! reconnects and resyncs (updated, failed, rolled back on the same
//! database); when the backup is restored the copy takes the lake back and
//! the machine that held it resyncs from it; when it goes critical the copy
//! stays apart for `qd restore`. With no such copy the lake is dumped on
//! the machine holding it, as before, and the room for that dump is
//! checked.
//!
//! The core picks the copy and tells the machines (`POST
//! /updater/v1/lake/drbd/rollback`); every call is idempotent under the
//! update's id, so a step can run twice.

use std::time::Duration;

use super::{Host, Replica, ReplicaState};
use crate::state::{LakeKept, OutcomeKind, State};

/// What the agent asks of the lake's rollback point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LakeAction {
    /// Keep a copy apart for the update (or say the lake is dumped).
    SetAside,
    /// Where it stands.
    Read,
    /// The update ended: the copy reconnects.
    Release,
    /// The backup is restored: the copy takes the lake back.
    Revert,
}

impl LakeAction {
    /// As the core names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SetAside => "set_aside",
            Self::Read => "read",
            Self::Release => "release",
            Self::Revert => "revert",
        }
    }
}

/// How the core keeps the lake for an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LakePoint {
    /// The lake is not under DRBD (or the core does not say): as before.
    None,
    /// No other copy is up to date: the lake is dumped; why.
    Dump(String),
    /// The copy on `machine`; `state`: `candidate`, `asked`, `apart`,
    /// `lost`, `reverting`, `reverted`, `released`.
    Replica { machine: String, state: String },
}

/// How often the core is asked while a copy goes apart or takes the lake.
pub const LAKE_POLL: Duration = Duration::from_secs(5);
/// How long a copy may take to go apart (qd-node applies the layout every
/// minute).
pub const APART_WITHIN: Duration = Duration::from_secs(240);
/// How long the copy may take to hold the lake again.
pub const REVERT_WITHIN: Duration = Duration::from_secs(900);

/// The update's id for the core: its version and when its backup began.
fn update_id(s: &State, version: &str) -> String {
    let at = s.phase_since.map_or(0, |t| t.timestamp());
    format!("update-{version}-{at}")
}

/// Ask the core until `done` says it is there, at most `within`; the last
/// answer either way.
fn wait_for(
    host: &dyn Host,
    id: &str,
    within: Duration,
    done: impl Fn(&str) -> bool,
) -> Result<LakePoint, String> {
    let since = host.now();
    loop {
        let point = host.lake_rollback(id, LakeAction::Read)?;
        match &point {
            LakePoint::Replica { state, .. } if done(state) => return Ok(point),
            LakePoint::Replica { state, .. } if state == "lost" || state == "released" => {
                return Ok(point)
            }
            LakePoint::Replica { .. } => {}
            _ => return Ok(point),
        }
        if (host.now() - since).to_std().unwrap_or_default() >= within {
            return Ok(point);
        }
        host.wait(LAKE_POLL);
    }
}

/// Before the backup: keep a copy apart, or (no copy, or it did not go
/// apart) dump the lake, whose volumes join `dump`, after checking the room
/// for it. The path is written into the state; an error refuses the backup.
pub(super) fn keep(
    host: &dyn Host,
    s: &mut State,
    version: &str,
    dump: &mut Vec<Replica>,
) -> Result<(), String> {
    let id = match &s.lake {
        Some(kept) => kept.id.clone(),
        None => update_id(s, version),
    };
    let why = match host.lake_rollback(&id, LakeAction::SetAside) {
        Ok(LakePoint::None) => {
            s.lake = None;
            return Ok(());
        }
        Ok(LakePoint::Dump(why)) => why,
        Ok(LakePoint::Replica { machine, .. }) => {
            let point = wait_for(host, &id, APART_WITHIN, |st| st == "apart")?;
            match point {
                LakePoint::Replica { state, .. } if state == "apart" => {
                    tracing::info!(
                        version = %version,
                        phase = "backing_up",
                        machine = %machine,
                        lake = "replica",
                        "the lake's copy on {machine} is kept apart for the update: the lake \
                         is not dumped"
                    );
                    s.lake = Some(LakeKept {
                        id,
                        machine: Some(machine),
                        why: None,
                        reverted: false,
                    });
                    return host.save(s);
                }
                other => {
                    let _ = host.lake_rollback(&id, LakeAction::Release);
                    match other {
                        LakePoint::Replica { state, .. } => {
                            format!("the copy on {machine} did not go apart ({state})")
                        }
                        LakePoint::Dump(why) => why,
                        LakePoint::None => format!("the copy on {machine} did not go apart"),
                    }
                }
            }
        }
        Err(e) => format!("the core did not keep a copy apart ({e})"),
    };
    // Dumped: every replicated volume the core called in sync is dumped
    // (only the DRBD lake's copy made it so), and it must fit.
    for r in host.replicas()? {
        if matches!(r.state, ReplicaState::InSync | ReplicaState::NoReplica)
            && !dump
                .iter()
                .any(|d| d.module == r.module && d.volume == r.volume)
        {
            dump.push(Replica {
                state: ReplicaState::NoReplica,
                ..r
            });
        }
    }
    host.role_backup_room(false)
        .map_err(|room| format!("no room for a role backup: {room}"))?;
    tracing::warn!(
        version = %version,
        phase = "backing_up",
        lake = "dump",
        "the lake is dumped on the machine holding it: {why}"
    );
    s.lake = Some(LakeKept {
        id,
        machine: None,
        why: Some(why),
        reverted: false,
    });
    host.save(s)
}

/// Ask the core to have the copy take the lake back until it has begun:
/// the core was just started on its restored database, so until it answers
/// (an error, or a 404 from its proxy read as no point) and until the copy
/// has reported again (its report in the restored database is as old as
/// the backup, and the core moves nothing on an old report) it is asked
/// again, at most `within`. A copy no longer apart cannot take it back.
fn ask_revert(host: &dyn Host, id: &str, within: Duration) -> Result<(), String> {
    let since = host.now();
    loop {
        let why = match host.lake_rollback(id, LakeAction::Revert) {
            Ok(LakePoint::Replica { state, .. }) if state == "lost" => {
                return Err("the lake's copy kept apart is no longer apart".into())
            }
            Ok(LakePoint::Replica { state, .. }) if state == "asked" || state == "apart" => {
                format!("the copy has not begun to take it back ({state})")
            }
            Ok(LakePoint::Replica { .. }) => return Ok(()),
            Ok(LakePoint::Dump(why)) => why,
            Ok(LakePoint::None) => "the core does not answer for it yet".into(),
            Err(e) => e,
        };
        if (host.now() - since).to_std().unwrap_or_default() >= within {
            return Err(format!(
                "the core did not have the lake's copy take the lake back ({why})"
            ));
        }
        host.wait(LAKE_POLL);
    }
}

/// The backup is restored: the core alone is started on its restored
/// database, then the copy kept apart takes the lake back, and the machine
/// that held it resyncs from it; the other modules start after. Nothing to
/// do when the lake was dumped (its dump is a person's `qd-node restore`).
pub(super) fn revert(host: &dyn Host, s: &mut State) -> Result<(), String> {
    let Some(kept) = s.lake.clone() else {
        return Ok(());
    };
    let Some(machine) = kept.machine.clone() else {
        return Ok(());
    };
    if kept.reverted {
        host.lake_moved();
        return Ok(());
    }
    let t = std::time::Instant::now();
    host.start_core()
        .map_err(|e| format!("the core did not start to put the lake back: {e}"))?;
    ask_revert(host, &kept.id, REVERT_WITHIN)?;
    match wait_for(host, &kept.id, REVERT_WITHIN, |st| st == "reverted")? {
        LakePoint::Replica { state, .. } if state == "reverted" || state == "released" => {
            tracing::warn!(
                phase = "restoring",
                machine = %machine,
                lake = "replica",
                duration_ms = super::millis(t),
                "the lake is back from the copy on {machine} kept apart before the update"
            );
            s.lake = Some(LakeKept {
                reverted: true,
                ..kept
            });
            host.save(s)?;
            host.lake_moved();
            Ok(())
        }
        LakePoint::Replica { state, .. } => Err(format!(
            "the lake's copy on {machine} did not take the lake back ({state})"
        )),
        _ => Err(format!(
            "the core no longer keeps the lake's copy on {machine} apart"
        )),
    }
}

/// When the update ends as `kind`: the copy reconnects (unless it went
/// critical, when it stays apart for `qd restore`), and the line its
/// outcome ends with ("Lake: …"); none when the lake was not under DRBD.
pub(super) fn end(host: &dyn Host, s: &mut State, kind: OutcomeKind) -> Option<String> {
    let kept = s.lake.clone()?;
    let Some(machine) = kept.machine.clone() else {
        s.lake = None;
        return (kind != OutcomeKind::Failed).then(|| {
            format!(
                "Lake: dumped on the machine holding it before the update ({}).",
                kept.why.unwrap_or_default()
            )
        });
    };
    if kind == OutcomeKind::Critical && !kept.reverted {
        return Some(format!(
            "Lake: the copy on {machine} is still kept apart as it was before the update; \
             qd restore puts it back."
        ));
    }
    let released = host.lake_rollback(&kept.id, LakeAction::Release);
    if let Err(e) = &released {
        tracing::warn!(machine = %machine, "the lake's copy kept apart was not released: {e}");
    } else {
        tracing::info!(machine = %machine, lake = "replica", "the lake's copy kept apart reconnects");
    }
    s.lake = None;
    Some(if kept.reverted {
        format!("Lake: put back from the copy on {machine}, kept apart before the update.")
    } else if released.is_err() {
        format!(
            "Lake: the copy on {machine} was kept apart during the update; it reconnects at \
             the next update (the core did not answer)."
        )
    } else if kind == OutcomeKind::Failed {
        format!("Lake: the copy on {machine} was kept apart and reconnected; nothing changed.")
    } else {
        format!(
            "Lake: the copy on {machine} was kept apart during the update and reconnected \
             after it; no dump was taken."
        )
    })
}

/// Whether a copy of the lake is to be kept apart (so its dump needs no
/// room), logged before maintenance.
pub(super) fn planned(host: &dyn Host, version: &str) -> bool {
    match host.lake_point().unwrap_or(LakePoint::None) {
        LakePoint::Replica { machine, .. } => {
            tracing::info!(
                version = %version,
                machine = %machine,
                lake = "replica",
                "the lake's copy on {machine} is to be kept apart: the lake is not dumped"
            );
            true
        }
        LakePoint::Dump(why) => {
            tracing::info!(version = %version, lake = "dump", "the lake is to be dumped: {why}");
            false
        }
        LakePoint::None => false,
    }
}
