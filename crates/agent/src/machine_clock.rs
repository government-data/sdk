//! `qd doctor`'s `clock` line (2026-12-24): each joined machine's clock
//! against the master's, as the core measured it when the machine's last
//! role-state report came (`GET /updater/v1/machines/rollout`'s `clock`),
//! and whether its time service says it is synchronised. lake-1's clock
//! fell ~70 s behind that day: RustFS stamped a new Iceberg table with its
//! own time, Trino's snapshot carried the master's, and Iceberg refuses
//! metadata updated more than a minute before its last snapshot. WARN past
//! [`WARN_MS`] or unsynchronised, FAIL past [`FAIL_MS`] (Iceberg's limit is
//! 60 s); the master's own time service too.

use crate::doctor::{Finding, Outcome};

/// Off by more than this: WARN.
pub const WARN_MS: i64 = 2_000;
/// Off by more than this: FAIL.
pub const FAIL_MS: i64 = 30_000;

/// A joined machine's clock as the core last measured it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct MachineClock {
    pub name: String,
    /// Its clock minus the master's, in milliseconds (negative: behind).
    pub offset_ms: i64,
    /// What its time service says; `None` when it does not say.
    #[serde(default)]
    pub synchronized: Option<bool>,
}

fn seconds(ms: i64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let s = ms.unsigned_abs() as f64 / 1000.0;
    let side = if ms < 0 { "behind" } else { "ahead of" };
    format!("{s:.1} s {side} the master")
}

/// The `clock` line: every machine off, worst first; `master_synchronized`,
/// what this server's time service says (`None`: not known). No joined
/// machine reporting its clock and the master fine: PASS saying so.
pub fn doctor(machines: &[MachineClock], master_synchronized: Option<bool>) -> Finding {
    let mut fail = Vec::new();
    let mut warn = Vec::new();
    if master_synchronized == Some(false) {
        warn.push("the master's time service is not synchronised (timedatectl)".to_string());
    }
    let mut sorted: Vec<&MachineClock> = machines.iter().collect();
    sorted.sort_by_key(|m| std::cmp::Reverse(m.offset_ms.unsigned_abs()));
    for m in sorted {
        let off = m.offset_ms.unsigned_abs();
        let unsynced = m.synchronized == Some(false);
        let mut said = format!("{}: {}", m.name, seconds(m.offset_ms));
        if unsynced {
            said.push_str(", its time service not synchronised");
        }
        if off > FAIL_MS.unsigned_abs() {
            fail.push(said);
        } else if off > WARN_MS.unsigned_abs() || unsynced {
            warn.push(said);
        }
    }
    let fix = "check the machine's time service (timedatectl, chrony/systemd-timesyncd): \
               the lake refuses tables written by a clock a minute off";
    if !fail.is_empty() {
        fail.extend(warn);
        return finding(Outcome::Fail, format!("{} ({fix})", fail.join("; ")));
    }
    if !warn.is_empty() {
        return finding(Outcome::Warn, format!("{} ({fix})", warn.join("; ")));
    }
    let detail = if machines.is_empty() {
        "no joined machine reports its clock yet".to_string()
    } else {
        let worst = machines
            .iter()
            .map(|m| m.offset_ms.unsigned_abs())
            .max()
            .unwrap_or(0);
        format!(
            "{} machine(s) within {} ms of the master",
            machines.len(),
            worst
        )
    };
    finding(Outcome::Pass, detail)
}

fn finding(outcome: Outcome, detail: String) -> Finding {
    Finding {
        check: "clock",
        outcome,
        detail,
    }
}

/// This server's time service: `timedatectl show --property=NTPSynchronized`.
pub fn master_synchronized() -> Option<bool> {
    let out = std::process::Command::new("timedatectl")
        .args(["show", "--property=NTPSynchronized", "--value"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    match String::from_utf8_lossy(&out.stdout).trim() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(name: &str, offset_ms: i64, synchronized: Option<bool>) -> MachineClock {
        MachineClock {
            name: name.into(),
            offset_ms,
            synchronized,
        }
    }

    #[test]
    fn machines_close_to_the_master_pass() {
        let f = doctor(
            &[at("lake-1", -40, Some(true)), at("trino-worker", 120, None)],
            Some(true),
        );
        assert_eq!(f.outcome, Outcome::Pass, "{f:?}");
        assert!(f.detail.contains("2 machine(s) within 120 ms"), "{f:?}");
        assert_eq!(doctor(&[], None).outcome, Outcome::Pass);
    }

    #[test]
    fn a_few_seconds_or_an_unsynchronised_service_warns_naming_the_machine() {
        let f = doctor(&[at("lake-1", -2_500, Some(true))], Some(true));
        assert_eq!(f.outcome, Outcome::Warn, "{f:?}");
        assert!(
            f.detail.contains("lake-1: 2.5 s behind the master"),
            "{f:?}"
        );
        let f = doctor(&[at("lake-1", 10, Some(false))], Some(true));
        assert_eq!(f.outcome, Outcome::Warn, "{f:?}");
        assert!(f.detail.contains("not synchronised"), "{f:?}");
        let f = doctor(&[at("lake-1", 10, Some(true))], Some(false));
        assert_eq!(f.outcome, Outcome::Warn, "{f:?}");
        assert!(f.detail.contains("the master's time service"), "{f:?}");
    }

    #[test]
    fn past_thirty_seconds_fails_the_worst_first() {
        let f = doctor(
            &[
                at("trino-worker", 3_000, Some(true)),
                at("lake-1", -70_250, Some(false)),
            ],
            Some(true),
        );
        assert_eq!(f.outcome, Outcome::Fail, "{f:?}");
        assert!(
            f.detail
                .starts_with("lake-1: 70.2 s behind the master, its time service not synchronised; trino-worker: 3.0 s ahead of the master"),
            "{f:?}"
        );
    }
}
