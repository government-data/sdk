//! The copies at the target, and which the retention removes (decision
//! 0029).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};

use super::copy::{key, MANIFEST};
use super::store::Store;

/// A backup's copy on the target, by its objects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    /// Its manifest is there.
    pub whole: bool,
    pub objects: Vec<String>,
}

/// The copies under `prefix`, by name (oldest first); only names that are
/// a backup's.
pub fn remotes(store: &dyn Store, prefix: &str) -> Result<Vec<Remote>, String> {
    let base = key(prefix, "");
    let mut by: BTreeMap<String, Remote> = BTreeMap::new();
    for k in store.list(&base)? {
        let Some((name, rest)) = k[base.len()..].split_once('/') else {
            continue;
        };
        if !crate::postgres::is_backup_name(name) {
            continue;
        }
        let r = by.entry(name.to_string()).or_insert_with(|| Remote {
            name: name.to_string(),
            whole: false,
            objects: Vec::new(),
        });
        r.whole |= rest == MANIFEST;
        r.objects.push(k.clone());
    }
    Ok(by.into_values().collect())
}

/// When a backup of that name was taken.
pub fn taken(name: &str) -> Option<DateTime<Utc>> {
    chrono::NaiveDateTime::parse_from_str(name, crate::postgres::NAME)
        .ok()
        .map(|t| t.and_utc())
}

/// The copies retention removes at `now`: past the newest `keep` whole
/// ones or older than `keep_days` days (0: no such limit), never the
/// newest whole one; and those that are not whole, a day after they were
/// taken (an upload may still be under way). Nothing when both are 0.
pub fn expired(all: &[Remote], now: DateTime<Utc>, keep: usize, keep_days: u32) -> Vec<&Remote> {
    if keep == 0 && keep_days == 0 {
        return Vec::new();
    }
    let whole: Vec<&Remote> = all.iter().filter(|r| r.whole).collect();
    let newest = whole.last().map(|r| r.name.clone());
    let mut out = Vec::new();
    for (i, r) in all.iter().enumerate() {
        let age = taken(&r.name).map(|t| now - t);
        if !r.whole {
            if age.is_some_and(|a| a > chrono::Duration::days(1)) {
                out.push(r);
            }
            continue;
        }
        if Some(&r.name) == newest.as_ref() {
            continue;
        }
        let rank = whole.len() - whole.iter().position(|w| w.name == r.name).unwrap_or(i);
        let too_many = keep > 0 && rank > keep;
        let too_old =
            keep_days > 0 && age.is_some_and(|a| a > chrono::Duration::days(i64::from(keep_days)));
        if too_many || too_old {
            out.push(r);
        }
    }
    out
}

/// The expired copies deleted, manifest first (so a copy cut while being
/// deleted is no longer whole): their names.
pub fn prune(
    store: &dyn Store,
    prefix: &str,
    now: DateTime<Utc>,
    keep: usize,
    keep_days: u32,
) -> Result<Vec<String>, String> {
    let all = remotes(store, prefix)?;
    let mut gone = Vec::new();
    for r in expired(&all, now, keep, keep_days) {
        let manifest = key(prefix, &format!("{}/{MANIFEST}", r.name));
        if r.whole {
            store.delete(&manifest)?;
        }
        for o in r.objects.iter().filter(|o| **o != manifest) {
            store.delete(o)?;
        }
        gone.push(r.name.clone());
    }
    Ok(gone)
}
