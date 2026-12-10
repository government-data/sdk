//! `qd doctor`'s off-host lines (decision 0029).

use chrono::{DateTime, Utc};

use super::crypt::BackupKey;
use super::store::{self, Store};
use super::{key_file, local_backups, retention, State, Target};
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
    let target = match Target::load(paths) {
        Ok(t) => t,
        Err(e) => return vec![finding("off-host backups", Outcome::Warn, e)],
    };
    let warn_after = target.as_ref().map_or(36, |t| t.warn_after_hours);
    let mut out = vec![local_finding(paths, now, warn_after)];
    match target {
        None => out.push(finding(
            "off-host backups",
            Outcome::Warn,
            "none: the backups are on this server only; name a target with qd backup \
             remote set (decision 0029)"
                .into(),
        )),
        Some(target) => out.extend(remote_findings(paths, &target, now, open)),
    }
    out
}

/// The newest copy at the target, and whether the key was ever shown.
fn remote_findings(
    paths: &Paths,
    target: &Target,
    now: DateTime<Utc>,
    open: Open<'_>,
) -> Vec<Finding> {
    let warn_after = target.warn_after_hours;
    let key = match BackupKey::load(&key_file(paths)) {
        Ok(k) => k,
        Err(e) => {
            return vec![finding(
                "off-host backups",
                Outcome::Fail,
                format!("no backup key ({e}): qd backup key import, or qd backup remote set"),
            )]
        }
    };
    let remotes = match open(target).and_then(|s| retention::remotes(s.as_ref(), &target.prefix)) {
        Ok(r) => r,
        Err(e) => {
            return vec![finding(
                "off-host backups",
                Outcome::Warn,
                format!("{} does not answer: {e}", target.describe()),
            )]
        }
    };
    let state = State::load(paths);
    let whole = remotes.iter().filter(|r| r.whole).count();
    let mut out = vec![match remotes.iter().rev().find(|r| r.whole) {
        None => finding(
            "off-host backups",
            Outcome::Warn,
            format!("no whole copy at {} yet", target.describe()),
        ),
        Some(r) if hours(&r.name, now).is_some_and(|h| h > i64::from(warn_after)) => finding(
            "off-host backups",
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
        Some(r) => finding(
            "off-host backups",
            Outcome::Pass,
            format!(
                "{whole} whole copies at {}, the newest {}, key {}",
                target.describe(),
                r.name,
                key.id()
            ),
        ),
    }];
    if state.key_shown.is_none() {
        out.push(finding(
            "backup key",
            Outcome::Warn,
            format!(
                "key {} was never shown: without it no copy can be read on another \
                 server; run qd backup key show and keep it off this server",
                key.id()
            ),
        ));
    }
    out
}
