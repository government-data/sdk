//! `qsdk withdraw` and `qsdk support` (decision 0029): a published
//! platform version taken out of support, in the channel's signed index.
//!
//! Withdrawing keeps the version's entry (so the number is never published
//! again and installations running it are told), marks it `withdrawn` with
//! a reason and `paused` (which every agent, old or new, already skips),
//! and signs the next index as `publish` does. With `purge`, its packages
//! that no version still offered names are deleted afterwards; an
//! installation running it then cannot add a module at that version (it
//! updates first).
//!
//! `support` sets or clears the last day a version is supported: from the
//! next day the installations running it are told to update.

use chrono::{DateTime, SecondsFormat, Utc};
use index_model::{Channel, Index, IndexKey, Withdrawal};
use semver::Version;

use super::{channel_key, published, sign_and_write, DigestSigner, Store};

/// What a withdrawal did.
#[derive(Debug, PartialEq, Eq)]
pub struct Withdrawn {
    pub index_key: String,
    /// The new index's sequence; none when the version was already
    /// withdrawn (only its packages were purged).
    pub sequence: Option<u64>,
    /// Package keys deleted.
    pub purged: Vec<String>,
    /// Its package keys kept because a version still offered names them.
    pub shared: Vec<String>,
    /// How many versions of the channel are still offered (not withdrawn
    /// nor paused).
    pub offered: usize,
}

/// `reason`, or a word saying there is none.
pub fn reason_or_none(reason: &str) -> &str {
    let reason = reason.trim();
    if reason.is_empty() {
        "no reason given"
    } else {
        reason
    }
}

/// The channel's published index, which must exist and list `version`.
fn current(
    store: &dyn Store,
    channel: Channel,
    key: &IndexKey,
    version: &Version,
) -> Result<Index, String> {
    let at = channel_key(channel);
    let index = published(store, channel, key)?.ok_or(format!("{at} is not published yet"))?;
    if !index.versions.iter().any(|v| v.version == *version) {
        return Err(format!("{version} is not in {at}"));
    }
    Ok(index)
}

/// `index` with the next sequence at `now`, checked by the index's own
/// rules, signed and written.
pub(super) fn write_next(
    store: &dyn Store,
    signer: &dyn DigestSigner,
    key: &IndexKey,
    mut index: Index,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    index.sequence += 1;
    index.published_at = now.to_rfc3339_opts(SecondsFormat::Secs, true);
    let bytes = serde_json::to_vec_pretty(&index).map_err(|e| e.to_string())?;
    Index::parse(&bytes).map_err(|e| format!("the next index is refused: {e}"))?;
    sign_and_write(store, signer, key, index.channel, &index, bytes)?;
    Ok(index.sequence)
}

/// Withdraw `version` from `channel` with `reason`; with `purge`, delete
/// the packages only it names among the versions not withdrawn. Run again
/// on a withdrawn version it only purges (with `purge`), else it refuses.
#[allow(clippy::too_many_arguments)]
pub fn withdraw(
    store: &dyn Store,
    signer: &dyn DigestSigner,
    key: &IndexKey,
    channel: Channel,
    version: &Version,
    reason: &str,
    purge: bool,
    now: DateTime<Utc>,
) -> Result<Withdrawn, String> {
    let at = channel_key(channel);
    if reason.trim().is_empty() {
        return Err("--reason is required: the installations' administrators read it".into());
    }
    let mut index = current(store, channel, key, version)?;
    let entry = index
        .versions
        .iter_mut()
        .find(|v| v.version == *version)
        .ok_or(format!("{version} is not in {at}"))?;
    let sequence = if entry.withdrawn.is_some() {
        if !purge {
            return Err(format!(
                "{version} is already withdrawn from {at}; --purge deletes its packages"
            ));
        }
        None
    } else {
        entry.paused = true;
        entry.withdrawn = Some(Withdrawal {
            at: now.to_rfc3339_opts(SecondsFormat::Secs, true),
            reason: reason.trim().to_string(),
        });
        Some(write_next(store, signer, key, index.clone(), now)?)
    };

    let (mut purged, mut shared) = (Vec::new(), Vec::new());
    if purge {
        let entry = index
            .versions
            .iter()
            .find(|v| v.version == *version)
            .ok_or(format!("{version} is not in {at}"))?;
        for m in entry.modules.values() {
            let k = &m.package.key;
            let still = index
                .versions
                .iter()
                .filter(|v| v.version != *version && v.withdrawn.is_none())
                .any(|v| v.modules.values().any(|o| o.package.key == *k));
            if still {
                shared.push(k.clone());
            } else {
                store.delete(k)?;
                purged.push(k.clone());
            }
        }
    }
    let offered = index
        .versions
        .iter()
        .filter(|v| v.withdrawn.is_none() && !v.paused)
        .count();
    Ok(Withdrawn {
        index_key: at,
        sequence,
        purged,
        shared,
        offered,
    })
}

/// Set `version`'s last supported day to `until` (`YYYY-MM-DD`), or clear
/// it with `None`. Returns the new index's sequence, none when nothing
/// changed.
pub fn support(
    store: &dyn Store,
    signer: &dyn DigestSigner,
    key: &IndexKey,
    channel: Channel,
    version: &Version,
    until: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Option<u64>, String> {
    if let Some(d) = until.filter(|d| !index_model::is_date(d)) {
        return Err(format!("--until {d:?}: a day, YYYY-MM-DD, or none"));
    }
    let mut index = current(store, channel, key, version)?;
    let entry = index
        .versions
        .iter_mut()
        .find(|v| v.version == *version)
        .ok_or(format!("{version} is not in {}", channel_key(channel)))?;
    if entry.supported_until.as_deref() == until {
        return Ok(None);
    }
    entry.supported_until = until.map(str::to_string);
    write_next(store, signer, key, index, now).map(Some)
}
