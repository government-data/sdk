//! `qsdk origin move` and `qsdk origin cancel` (decision 0032): the
//! release origin's move announced in the channel's signed index, or
//! taken back.
//!
//! Before announcing, the new origin's index is read with the publisher's
//! own credentials and must verify with the key the move announces (or
//! the current one): an installation would refuse a move it cannot follow,
//! and an announcement nobody can follow only fills the installations'
//! warnings. The versions the current index offers and the new one lacks
//! are named: installations moved there would not be offered them.

use chrono::{DateTime, SecondsFormat, Utc};
use index_model::{Channel, IndexKey, Origin};

use super::withdraw::write_next;
use super::{channel_key, published, DigestSigner, Store};

/// What an announcement did.
#[derive(Debug, PartialEq, Eq)]
pub struct Announced {
    pub index_key: String,
    /// The current index's new sequence; none when it already announced
    /// this move.
    pub sequence: Option<u64>,
    /// The record's fingerprint, as the installations name it.
    pub fingerprint: String,
    /// The new origin's index: its sequence (none when not read).
    pub new_sequence: Option<u64>,
    /// Versions the current index offers that the new one does not list.
    pub missing: Vec<String>,
}

/// Announce `origin` in `channel`'s index at `now`. `new_store` is the new
/// origin's bucket, read to check its index verifies with the announced
/// key (or `key`); none skips that check (the publisher's credentials do
/// not reach it), and says so.
#[allow(clippy::too_many_arguments)]
pub fn announce(
    store: &dyn Store,
    signer: &dyn DigestSigner,
    key: &IndexKey,
    channel: Channel,
    mut origin: Origin,
    new_store: Option<&dyn Store>,
    now: DateTime<Utc>,
) -> Result<Announced, String> {
    let at = channel_key(channel);
    origin
        .validate()
        .map_err(|e| format!("the new origin: {e}"))?;
    let index = published(store, channel, key)?.ok_or(format!("{at} is not published yet"))?;
    let (new_sequence, missing) = match new_store {
        None => (None, Vec::new()),
        Some(new) => {
            let new_key = match &origin.index_key {
                Some(pem) => IndexKey::from_public_key_pem(pem).map_err(|e| e.to_string())?,
                None => key.clone(),
            };
            let there = published(new, channel, &new_key)
                .map_err(|e| format!("the new origin: {e}"))?
                .ok_or(format!(
                    "the new origin has no {at}: publish the versions there first"
                ))?;
            let missing = index
                .versions
                .iter()
                .filter(|v| v.withdrawn.is_none() && !v.paused)
                .filter(|v| !there.versions.iter().any(|t| t.version == v.version))
                .map(|v| v.version.to_string())
                .collect();
            (Some(there.sequence), missing)
        }
    };
    // The same place and key announced again: nothing to sign.
    if let Some(m) = &index.moved_to {
        if m.same_place(&origin) && m.index_key == origin.index_key && m.note == origin.note {
            return Ok(Announced {
                index_key: at,
                sequence: None,
                fingerprint: m.fingerprint(),
                new_sequence,
                missing,
            });
        }
    }
    origin.at = now.to_rfc3339_opts(SecondsFormat::Secs, true);
    let fingerprint = origin.fingerprint();
    let mut next = index;
    next.moved_to = Some(origin);
    let sequence = write_next(store, signer, key, next, now)?;
    Ok(Announced {
        index_key: at,
        sequence: Some(sequence),
        fingerprint,
        new_sequence,
        missing,
    })
}

/// Take the announced move back: the next index without `moved_to`. None
/// when none was announced. Installations that moved already stay where
/// they went (`qd origin revert` there).
pub fn cancel(
    store: &dyn Store,
    signer: &dyn DigestSigner,
    key: &IndexKey,
    channel: Channel,
    now: DateTime<Utc>,
) -> Result<Option<u64>, String> {
    let at = channel_key(channel);
    let mut index = published(store, channel, key)?.ok_or(format!("{at} is not published yet"))?;
    if index.moved_to.take().is_none() {
        return Ok(None);
    }
    write_next(store, signer, key, index, now).map(Some)
}
