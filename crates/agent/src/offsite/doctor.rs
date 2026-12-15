//! `qd doctor`'s off-host lines (decision 0034).

use chrono::{DateTime, Utc};

use super::crypt::BackupKey;
use super::store::{self, Store};
use super::{key_file, local_backups, retention, State, Target, Which};
use crate::doctor::{Finding, Outcome};
use crate::paths::Paths;

/// `qd doctor`'s lines: how old the newest backup is here and there, and
/// whether the target answers.
pub fn doctor(paths: &Paths) -> Vec<Finding> {
    doctor_with(paths, Utc::now(), &|t| {
        store::S3::new(t).map(|s| Box::new(s) as Box<dyn Store>)
    })
}

/// Opens the target's store (a fake in tests).
pub type Open<'a> = &'a dyn Fn(&Target) -> Result<Box<dyn Store>, String>;

fn finding(check: &'static str, outcome: Outcome, detail: String) -> Finding {
    Finding {
        check,
        outcome,
        detail,
    }
}

/// Hours since the backup `name` was taken.
fn hours(name: &str, now: DateTime<Utc>) -> Option<i64> {
    retention::taken(name).map(|t| (now - t).num_hours())
}

/// The newest backup on this server.
fn local_finding(paths: &Paths, now: DateTime<Utc>, warn_after: u32) -> Finding {
    let local = local_backups(paths);
    match local.last() {
        None => finding(
            "backups",
            Outcome::Warn,
            format!("none in {}", paths.backups_dir().display()),
        ),
        Some(n) if hours(n, now).is_some_and(|h| h > i64::from(warn_after)) => finding(
            "backups",
            Outcome::Warn,
            format!(
                "the newest, {n}, is {} h old (more than {warn_after} h)",
                hours(n, now).unwrap_or_default()
            ),
        ),
        Some(n) => finding(
            "backups",
            Outcome::Pass,
            format!("{} here, the newest {n}", local.len()),
        ),
    }
}

pub fn doctor_with(paths: &Paths, now: DateTime<Utc>, open: Open<'_>) -> Vec<Finding> {
    let targets = super::targets(paths);
    let warn_after = targets
        .iter()
        .map(|(_, t)| t.warn_after_hours)
        .min()
        .unwrap_or(36);
    let mut out = vec![local_finding(paths, now, warn_after)];
    if targets.is_empty() {
        out.push(finding(
            "off-host backups",
            Outcome::Warn,
            "none: the backups are on this server only; the lake's target is made once a \
             lake machine is approved (decision 0034), or name one with qd backup remote set"
                .into(),
        ));
        return out;
    }
    let key = match BackupKey::load(&key_file(paths)) {
        Ok(k) => k,
        Err(e) => {
            out.push(finding(
                "backup key",
                Outcome::Fail,
                format!("no backup key ({e}): qd backup kit import FILE"),
            ));
            return out;
        }
    };
    for (which, target) in &targets {
        out.push(target_finding(paths, *which, target, &key, now, open));
    }
    out.push(kit_finding(paths, now));
    out
}

/// The newest copy at one target.
fn target_finding(
    paths: &Paths,
    which: Which,
    target: &Target,
    key: &BackupKey,
    now: DateTime<Utc>,
    open: Open<'_>,
) -> Finding {
    let check = match which {
        Which::Lake => "lake backups",
        Which::Remote => "off-host backups",
    };
    let warn_after = target.warn_after_hours;
    let store = open(target);
    let lock = store.as_ref().ok().map(|s| s.lock());
    let remotes = match store.and_then(|s| retention::remotes(s.as_ref(), &target.prefix)) {
        Ok(r) => r,
        Err(e) => {
            return finding(
                check,
                Outcome::Warn,
                format!("{} does not answer: {e}", target.describe()),
            )
        }
    };
    let state = State::load_for(paths, which);
    let whole = remotes.iter().filter(|r| r.whole).count();
    match remotes.iter().rev().find(|r| r.whole) {
        None => finding(
            check,
            Outcome::Warn,
            format!(
                "no whole copy at {} yet{}",
                target.describe(),
                state
                    .failed
                    .as_ref()
                    .map_or_else(String::new, |f| format!("; last failure: {}", f.why)),
            ),
        ),
        Some(r) if hours(&r.name, now).is_some_and(|h| h > i64::from(warn_after)) => finding(
            check,
            Outcome::Warn,
            format!(
                "the newest copy, {}, is {} h old (more than {warn_after} h){}",
                r.name,
                hours(&r.name, now).unwrap_or_default(),
                state
                    .failed
                    .as_ref()
                    .map_or_else(String::new, |f| format!("; last failure: {}", f.why)),
            ),
        ),
        Some(r) => {
            let text = format!(
                "{whole} whole copies at {}, the newest {}, key {}",
                target.describe(),
                r.name,
                key.id()
            );
            match (which, lock) {
                (_, Some(Ok(Some((mode, days))))) => finding(
                    check,
                    Outcome::Pass,
                    format!("{text}; object lock {mode} {days} days"),
                ),
                (Which::Lake, Some(Ok(None))) => finding(
                    check,
                    Outcome::Warn,
                    format!(
                        "{text}; no object lock on the bucket: a lake administrator could \
                         delete the copies (the lake module sets it, sdk decision 0034)"
                    ),
                ),
                (_, Some(Err(e))) => finding(
                    check,
                    Outcome::Pass,
                    format!("{text}; object lock not read: {e}"),
                ),
                _ => finding(check, Outcome::Pass, text),
            }
        }
    }
}

/// Whether a recovery kit that still reaches the copies was written.
pub(super) fn kit_finding(paths: &Paths, now: DateTime<Utc>) -> Finding {
    let state = State::load(paths);
    let Some(kit) = state.kit else {
        return finding(
            "recovery kit",
            Outcome::Warn,
            "never written: without it a new server cannot reach nor read the copies; run \
             qd backup kit --out FILE and keep it off this server (decision 0034)"
                .into(),
        );
    };
    let written = kit.at.format("%Y-%m-%d %H:%M UTC");
    let now_serial = super::kit::agent_serial(paths);
    if let (Some(theirs), Some(ours)) = (&kit.certificate_serial, &now_serial) {
        if theirs != ours {
            return finding(
                "recovery kit",
                Outcome::Warn,
                format!(
                    "the one written {written} carries the agent certificate {theirs}, no \
                     longer this server's (signed again: a server restored from that kit \
                     revokes it, and the gates refuse it): qd backup kit --out FILE again"
                ),
            );
        }
    }
    match super::kit::current_fingerprint(paths) {
        Ok(f) if f != kit.fingerprint => {
            return finding(
                "recovery kit",
                Outcome::Warn,
                format!(
                    "the one written {written} no longer reaches the copies (the key, a \
                     target or its keys changed): qd backup kit --out FILE again"
                ),
            )
        }
        Err(e) => return finding("recovery kit", Outcome::Warn, e),
        Ok(_) => {}
    }
    match kit.certificate_until {
        Some(u) if u - now < chrono::Duration::days(30) => finding(
            "recovery kit",
            Outcome::Warn,
            format!(
                "the one written {written} carries a certificate that ends {}: qd backup kit \
                 --out FILE again",
                u.format("%Y-%m-%d")
            ),
        ),
        _ => finding("recovery kit", Outcome::Pass, format!("written {written}")),
    }
}
