//! Which version an installation is offered: the agent decides it on its own
//! from the index, with no service in between.

use semver::Version;
use sha2::{Digest, Sha256};

use crate::{Index, PlatformVersion, Rollout};

/// How an installation appears among a rollout's pilots: the SHA-256 (hex)
/// of its id, so the index, which every installation reads, names none.
pub fn installation_hash(installation: &str) -> String {
    hex::encode(Sha256::digest(installation.as_bytes()))
}

/// The installation's place in a percentage rollout, 0 to 99. It depends
/// only on the id, so the same installations go first in every rollout:
/// early adopters stay early, and a stage only ever adds installations.
pub fn bucket(installation: &str) -> u8 {
    let digest = Sha256::digest(format!("government-data rollout:{installation}").as_bytes());
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest[..8]);
    // The remainder of a division by 100 always fits in a u8.
    (u64::from_be_bytes(first) % 100) as u8
}

impl Rollout {
    /// Whether this rollout reaches the installation.
    pub fn includes(&self, installation: &str) -> bool {
        u32::from(bucket(installation)) < u32::from(self.percent)
            || self
                .pilots
                .iter()
                .any(|p| *p == installation_hash(installation))
    }
}

/// What the index says of the version an installation runs (decision 0029).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Support {
    /// Supported; `until` its last supported day, when one is set.
    Supported { until: Option<String> },
    /// Its last supported day (`until`) has passed.
    Unsupported { until: String },
    /// Withdrawn: `reason` as the publisher wrote it.
    Withdrawn {
        at: String,
        reason: String,
        until: Option<String>,
    },
    /// The index does not list it (a development version, say).
    Unlisted,
}

impl Support {
    /// Whether an administrator should be told to move off it.
    pub fn warns(&self) -> bool {
        matches!(self, Self::Unsupported { .. } | Self::Withdrawn { .. })
    }
}

impl Index {
    /// The version this installation goes to, if any: the newest one that is
    /// newer than `installed`, may be applied on it (`upgrade_from`), is not
    /// paused nor withdrawn, and whose rollout reaches the installation.
    /// Never an older or equal version, whatever the index says.
    ///
    /// An installation on a withdrawn version is not held back by the
    /// rollout (decision 0029): the rollout spares installations that are
    /// well where they are, and a withdrawn version is not.
    pub fn offer(&self, installed: &Version, installation: &str) -> Option<&PlatformVersion> {
        let leaving = self
            .versions
            .iter()
            .any(|v| v.version == *installed && v.withdrawn.is_some());
        self.versions
            .iter()
            .filter(|v| v.version > *installed)
            .filter(|v| v.upgrade_from.matches(installed))
            .filter(|v| !v.paused && v.withdrawn.is_none())
            .filter(|v| leaving || v.rollout.includes(installation))
            .max_by(|a, b| a.version.cmp(&b.version))
    }

    /// What the index says of `installed` on `today` (UTC, `YYYY-MM-DD`):
    /// a version is unsupported from the day after its `supported_until`.
    pub fn support(&self, installed: &Version, today: &str) -> Support {
        let Some(v) = self.versions.iter().find(|v| v.version == *installed) else {
            return Support::Unlisted;
        };
        let until = v.supported_until.clone();
        if let Some(w) = &v.withdrawn {
            return Support::Withdrawn {
                at: w.at.clone(),
                reason: w.reason.clone(),
                until,
            };
        }
        match until {
            // Both are `YYYY-MM-DD`: their order is the days' order.
            Some(until) if today > until.as_str() => Support::Unsupported { until },
            until => Support::Supported { until },
        }
    }
}
