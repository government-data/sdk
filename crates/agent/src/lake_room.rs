//! Room on the lake machines (2026-12-12, the user's ruling "puedes tomar
//! más espacio"): the lake's data disk holds the lake and 30 days of locked
//! backups, and the machine holding the lake dumps the lake's volume to the
//! disk where qd-node keeps role backups (its root unless `QD_BACKUP_DIR`
//! names another) before each update, beside the dump kept from the last
//! one. qd-node checks that room itself before it stops anything (the
//! volume's bytes and a tenth); this reads the same figures earlier, from
//! each lake machine's report (`GET /updater/v1/lake/drbd`'s `disks`):
//!
//! - `qd doctor` warns when the lake's file system is fuller than
//!   [`FULL_PERCENT`] (`QD_DOCTOR_LAKE_FULL_PERCENT` sets another), and
//!   when a lake machine has less room for role backups than the lake's
//!   role backup needs (any copy may come to hold the lake);
//! - an update refuses before maintenance, naming the machine holding the
//!   lake, the bytes needed and free, when its dump would not fit.
//!
//! A report older than three minutes, a figure not reported (an older
//! qd-node or core) or a lake not under DRBD: nothing is said.

use serde::Deserialize;

use updater::engine::LakePoint;

use crate::doctor::{Finding, Outcome};

/// How full the lake's file system may be before the doctor warns.
pub const FULL_PERCENT: u64 = 80;

/// The variable that sets another threshold, 1 to 100.
pub const FULL_PERCENT_VAR: &str = "QD_DOCTOR_LAKE_FULL_PERCENT";

/// What a lake machine said of its disks, as the core hands it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LakeDisk {
    pub machine: String,
    #[serde(default)]
    pub stale: bool,
    /// The lake's file system is mounted there: it holds the lake.
    #[serde(default)]
    pub mounted: bool,
    #[serde(default)]
    pub fs_bytes: Option<u64>,
    #[serde(default)]
    pub fs_free_bytes: Option<u64>,
    /// Where its role backups go.
    #[serde(default)]
    pub backups_bytes: Option<u64>,
    #[serde(default)]
    pub backups_free_bytes: Option<u64>,
}

/// The core's `rollback_point` (`GET /updater/v1/lake/drbd`, `POST
/// …/lake/drbd/rollback`): `path` `none`, `dump` (with `why`) or `replica`
/// (with `machine` and `state`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PointAnswer {
    pub path: String,
    #[serde(default)]
    pub machine: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub why: Option<String>,
}

impl PointAnswer {
    /// As the update engine reads it; a path it does not know is `none`.
    pub fn point(self) -> LakePoint {
        match (self.path.as_str(), self.machine) {
            ("replica", Some(machine)) => LakePoint::Replica {
                machine,
                state: self.state.unwrap_or_default(),
            },
            ("dump", _) => LakePoint::Dump(self.why.unwrap_or_default()),
            _ => LakePoint::None,
        }
    }
}

/// The lake's file system as the machine holding it says: (that machine,
/// bytes used, size).
fn lake(disks: &[LakeDisk]) -> Option<(&LakeDisk, u64, u64)> {
    disks.iter().find_map(|d| {
        let (size, free) = (d.fs_bytes?, d.fs_free_bytes?);
        (d.mounted && !d.stale && size > 0).then(|| (d, size.saturating_sub(free), size))
    })
}

/// The bytes the lake uses on its disk, as the machine holding it says.
pub fn lake_used(disks: &[LakeDisk]) -> Option<u64> {
    lake(disks).map(|(_, used, _)| used)
}

/// What the lake's role backup needs free: the lake's bytes and a tenth,
/// as qd-node asks before it stops anything.
pub fn needed(used: u64) -> u64 {
    used.saturating_add(used / 10)
}

/// The threshold `QD_DOCTOR_LAKE_FULL_PERCENT` sets, else [`FULL_PERCENT`].
pub fn full_percent(var: Option<&str>) -> u64 {
    var.and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|p| (1..=100).contains(p))
        .unwrap_or(FULL_PERCENT)
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// The doctor's findings: the lake's fill, and each lake machine's room for
/// the lake's role backup. None when no lake machine reported its disks.
pub fn doctor(disks: &[LakeDisk], full_percent: u64, point: &LakePoint) -> Vec<Finding> {
    let Some((holder, used, size)) = lake(disks) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let percent = used.saturating_mul(100) / size;
    let figures = format!("{} of {} ({used} of {size} bytes)", gb(used), gb(size));
    out.push(if percent >= full_percent {
        Finding {
            check: "lake disk",
            outcome: Outcome::Warn,
            detail: format!(
                "{percent} % full on {}, {figures}, at or over {full_percent} %: grow every lake \
                 machine's data disk (the lake grows to the smallest; guide \"Lake copies\"); \
                 it holds the lake and 30 days of locked backups",
                holder.machine
            ),
        }
    } else {
        Finding {
            check: "lake disk",
            outcome: Outcome::Pass,
            detail: format!(
                "{percent} % full on {}, {figures} (warns at {full_percent} %)",
                holder.machine
            ),
        }
    });
    out.extend(rollback_finding(point));
    let need = needed(used);
    if let LakePoint::Replica { machine, .. } = point {
        out.push(Finding {
            check: "lake backup room",
            outcome: Outcome::Pass,
            detail: format!(
                "not needed: an update keeps the lake's copy on {machine} apart as its rollback \
                 point instead of dumping the lake ({} would be needed without that copy)",
                gb(need)
            ),
        });
        return out;
    }
    let mut short = Vec::new();
    let mut least: Option<(&str, u64)> = None;
    for d in disks.iter().filter(|d| !d.stale) {
        let Some(free) = d.backups_free_bytes else {
            continue;
        };
        if free < need {
            short.push(format!(
                "{} has {free} bytes free ({}) where its role backups go",
                d.machine,
                gb(free)
            ));
        }
        if least.is_none_or(|(_, l)| free < l) {
            least = Some((&d.machine, free));
        }
    }
    if !short.is_empty() {
        out.push(Finding {
            check: "lake backup room",
            outcome: Outcome::Warn,
            detail: format!(
                "{}; the lake's role backup before an update needs {need} bytes ({}, the lake's \
                 {used} and a tenth) on the machine holding the lake: grow its root disk (or the \
                 disk QD_BACKUP_DIR names), else the next update fails at its backup",
                short.join("; "),
                gb(need)
            ),
        });
    } else if let Some((machine, free)) = least {
        out.push(Finding {
            check: "lake backup room",
            outcome: Outcome::Pass,
            detail: format!(
                "every lake machine has room for the lake's role backup ({} needed; least free \
                 {} on {machine})",
                gb(need),
                gb(free)
            ),
        });
    }
    out
}

/// How an update keeps the lake (the user's ruling of 2026-12-13): a copy
/// up to date kept apart, or a dump; a copy kept apart now, outside an
/// update, warns.
fn rollback_finding(point: &LakePoint) -> Option<Finding> {
    let (outcome, detail) = match point {
        LakePoint::None => return None,
        LakePoint::Dump(why) => (
            Outcome::Pass,
            format!("an update dumps the lake on the machine holding it ({why})"),
        ),
        LakePoint::Replica { machine, state } if state == "candidate" => (
            Outcome::Pass,
            format!(
                "an update keeps the lake's copy on {machine} apart as its rollback point; no \
                 dump"
            ),
        ),
        LakePoint::Replica { machine, state } => (
            Outcome::Warn,
            format!(
                "the lake's copy on {machine} is kept apart for an update ({state}); it \
                 reconnects when that update ends (qd status); with no update under way, the \
                 next update puts it back"
            ),
        ),
    };
    Some(Finding {
        check: "lake rollback point",
        outcome,
        detail,
    })
}

/// Before an update stops anything: the machine holding the lake must have
/// room for the lake's role backup. Not known: it goes ahead (qd-node still
/// checks before it stops the lake).
pub fn before_update(disks: &[LakeDisk]) -> Result<(), String> {
    let Some((holder, used, _)) = lake(disks) else {
        return Ok(());
    };
    let Some(free) = holder.backups_free_bytes else {
        return Ok(());
    };
    let need = needed(used);
    if free >= need {
        return Ok(());
    }
    Err(format!(
        "{}, which holds the lake, has {free} bytes free where its role backup goes and the \
         lake's role backup needs {need} ({} needed, {} free): grow its root disk or free room \
         there, then update again; nothing was stopped",
        holder.machine,
        gb(need),
        gb(free)
    ))
}

#[cfg(test)]
#[path = "lake_room_tests.rs"]
mod tests;
