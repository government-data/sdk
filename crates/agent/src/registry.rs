//! The registry's credential for the installation's clusters (decision
//! 0013): only the agent holds AWS credentials, so it asks ECR for an
//! authorization token (12 hours) and hands it to government-data
//! (`PUT /updater/v1/registry`), which passes it over mTLS to the joined
//! machines of a role that needs those images. Handed at start, every 6
//! hours after a success, and again once government-data was told the
//! installed modules anew (its API restarted, and it keeps the token in
//! memory); 10 minutes after a failure, or while government-data does not
//! list the feature. Each round the agent also asks whether government-data
//! still holds one ([`Supply::lost`]): when it says no while the token last
//! handed is still valid, its API restarted outside an update, and the
//! modules, their roles' secrets and the token are handed again at once
//! (decisions 0013 and 0021). The token is a secret: never logged, never
//! written.

use std::cell::Cell;

use chrono::{DateTime, Duration, Utc};

use crate::host::Features;

/// How long after a success the token is handed again.
pub const EVERY: Duration = Duration::hours(6);
/// How long after a failure (or a core without the feature) it is tried
/// again.
pub const RETRY: Duration = Duration::minutes(10);
/// How long a token lasts when ECR does not say (its documented life).
pub const LIFE: Duration = Duration::hours(12);
/// A token handed that expires within this is not missed when government-data
/// no longer holds it: it forgot it at its expiry, not by a restart.
pub const MARGIN: Duration = Duration::minutes(5);

/// A registry's host and a temporary user and password for it.
#[derive(Clone, PartialEq, Eq)]
pub struct RegistryToken {
    pub host: String,
    pub username: String,
    pub password: String,
    pub expires_at: DateTime<Utc>,
}

impl std::fmt::Debug for RegistryToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryToken")
            .field("host", &self.host)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Where a token comes from: ECR, with the installation's credentials.
pub trait TokenSource {
    fn token(&self, now: DateTime<Utc>) -> Result<RegistryToken, String>;
}

/// Where it goes: government-data's `updater/v1`.
pub trait TokenSink {
    fn features(&self) -> Result<Features, String>;
    fn put_registry(&self, token: &RegistryToken) -> Result<(), String>;
    /// Whether government-data holds an unexpired token (`GET
    /// /updater/v1/version`'s `registry_token`); `None` when it does not
    /// say.
    fn holds_token(&self) -> Result<Option<bool>, String>;
}

/// What a call to [`Supply::supply_if_due`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Supplied {
    NotDue,
    /// Handed; it expires then.
    Handed(DateTime<Utc>),
    /// government-data does not list [`Features::REGISTRY_CREDENTIALS`].
    NotOffered,
    Failed(String),
}

/// When the token is handed next (`None`: now), and when the one last
/// handed expires.
#[derive(Debug, Default)]
pub struct Supply {
    next: Cell<Option<DateTime<Utc>>>,
    handed: Cell<Option<DateTime<Utc>>>,
}

impl Supply {
    /// Hand it at the next call, whenever it was last handed.
    pub fn again_now(&self) {
        self.next.set(None);
    }

    /// Whether government-data lost the token handed: it says it holds none
    /// while the one last handed is valid for more than [`MARGIN`] (its API
    /// restarted). Then the token is due at once, and it is not missed
    /// again before another is handed. A government-data that does not answer
    /// or does not say is not taken to have lost it.
    pub fn lost(&self, now: DateTime<Utc>, sink: &dyn TokenSink) -> bool {
        if !self.handed.get().is_some_and(|until| until > now + MARGIN) {
            return false;
        }
        if !matches!(sink.holds_token(), Ok(Some(false))) {
            return false;
        }
        self.handed.set(None);
        self.again_now();
        true
    }

    /// Hand a new token when it is due.
    pub fn supply_if_due(
        &self,
        now: DateTime<Utc>,
        source: &dyn TokenSource,
        sink: &dyn TokenSink,
    ) -> Supplied {
        if self.next.get().is_some_and(|next| now < next) {
            return Supplied::NotDue;
        }
        let done = match sink.features() {
            Ok(f) if !f.has(Features::REGISTRY_CREDENTIALS) => Supplied::NotOffered,
            Ok(_) => match source.token(now) {
                Ok(t) => match sink.put_registry(&t) {
                    Ok(()) => Supplied::Handed(t.expires_at),
                    Err(e) => Supplied::Failed(e),
                },
                Err(e) => Supplied::Failed(e),
            },
            Err(e) => Supplied::Failed(e),
        };
        let wait = if let Supplied::Handed(until) = done {
            self.handed.set(Some(until));
            EVERY
        } else {
            RETRY
        };
        self.next.set(Some(now + wait));
        done
    }
}

/// The origin's registry (decision 0033): ECR's token, a `basic`
/// registry's user and password (handed again as ECR's would be), or for an
/// anonymous registry an empty user and password, which the joined machines
/// take as "pull without logging in". The host is the registry's
/// (`host[:port]`), without its path. An `mtls` registry hands an empty
/// login too: the joined machines present their own certificate only if
/// the registry's CA trusts it (decision 0033, open).
impl TokenSource for crate::source::images::BoxedImages {
    fn token(&self, now: DateTime<Utc>) -> Result<RegistryToken, String> {
        let c = self.credential().map_err(|e| e.to_string())?;
        let (username, password) = c.login.clone().unwrap_or_default();
        Ok(RegistryToken {
            host: c.host().to_string(),
            username,
            password,
            expires_at: c.expires_at.unwrap_or(now + LIFE),
        })
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
