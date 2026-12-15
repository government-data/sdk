//! The lake's move into pools and its pools (core decision 0110), as the
//! core hands them beside the lake's DRBD (`GET /updater/v1/lake/drbd`:
//! `move`, `move_advise_bytes`, `leaving`, `pools`):
//!
//! - the backups' copies into the installation's lake wait while the
//!   lake's writes pause (the move's last moment, or a pool leaving);
//! - `qd doctor` advises the move once the lake holds more than the size
//!   the core advises it at (`LAKE_MOVE_ADVISE_BYTES`, 4 TiB), says where
//!   a move or a pool's leaving stands, and once moved reads each pool's
//!   space (warning from [`crate::lake_room::FULL_PERCENT`], as the lake's
//!   disk before).
//!
//! An older core says none of it: nothing waits, nothing is said.

use serde::Deserialize;

use crate::doctor::{Finding, Outcome};
use crate::lake_room::LakeDisk;

/// The move, while one was asked and not given up.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LakeMove {
    pub state: String,
    pub pool: String,
    #[serde(default)]
    pub writes_paused: bool,
}

/// A pool leaving the lake of pools.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Leaving {
    pub pool: String,
    pub state: String,
    #[serde(default)]
    pub error: Option<String>,
}

/// A pool's space as the lake says it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PoolSpace {
    pub name: String,
    pub phase: String,
    pub used_bytes: u64,
    pub total_bytes: u64,
}

/// What the core says of the move and the pools.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct LakePools {
    #[serde(default, rename = "move")]
    pub lake_move: Option<LakeMove>,
    #[serde(default)]
    pub move_advise_bytes: Option<u64>,
    #[serde(default)]
    pub leaving: Option<Leaving>,
    #[serde(default)]
    pub pools: Vec<PoolSpace>,
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

impl LakePools {
    /// Whether the lake's writes pause now.
    pub fn writes_paused(&self) -> bool {
        self.lake_move.as_ref().is_some_and(|m| m.writes_paused) || self.leaving.is_some()
    }

    /// The doctor's findings: the move advised or under way, a pool
    /// leaving, each pool's space.
    pub fn doctor(&self, disks: &[LakeDisk], full_percent: u64) -> Vec<Finding> {
        let mut out = Vec::new();
        let one = |outcome, detail: String| Finding {
            check: "lake move",
            outcome,
            detail,
        };
        match (&self.lake_move, self.move_advise_bytes) {
            (None, Some(advise)) => {
                if let Some(used) = crate::lake_room::lake_used(disks) {
                    out.push(if used >= advise {
                        one(
                            Outcome::Warn,
                            format!(
                                "the lake holds {}, over the {} the move into pools is advised \
                                 at: Settings → Lake → Move into pools (a pool of four machines of one \
                                 disk; guide \"Lake pools\")",
                                gb(used),
                                gb(advise)
                            ),
                        )
                    } else {
                        one(
                            Outcome::Pass,
                            format!(
                                "the lake holds {}; the move into pools is advised from {}",
                                gb(used),
                                gb(advise)
                            ),
                        )
                    });
                }
            }
            (Some(m), _) => out.push(match m.state.as_str() {
                "done" => one(Outcome::Pass, format!("the lake is in pools since its move into {}", m.pool)),
                "switched" => one(
                    Outcome::Warn,
                    format!(
                        "the lake moved into {}: retire the old lake machines in Settings → Machines",
                        m.pool
                    ),
                ),
                state => one(
                    Outcome::Warn,
                    format!("the lake is moving into {} ({state}): Settings → Lake", m.pool),
                ),
            }),
            (None, None) => {}
        }
        if let Some(l) = &self.leaving {
            let error = l
                .error
                .as_deref()
                .map(|e| format!("; its last step: {e}"))
                .unwrap_or_default();
            out.push(Finding {
                check: "lake pool leaving",
                outcome: Outcome::Warn,
                detail: format!(
                    "the pool {} is leaving the lake ({}): the lake's writes pause until its \
                     catalog is made again on the pools left{error}",
                    l.pool, l.state
                ),
            });
        }
        let mut full = Vec::new();
        let mut lines = Vec::new();
        for p in self.pools.iter().filter(|p| p.total_bytes > 0) {
            let percent = p.used_bytes.saturating_mul(100) / p.total_bytes;
            let line = format!("{} {percent} % of {}", p.name, gb(p.total_bytes));
            if percent >= full_percent && p.phase != "decommissioning" {
                full.push(line.clone());
            }
            lines.push(line);
        }
        if !full.is_empty() {
            out.push(Finding {
                check: "lake pools",
                outcome: Outcome::Warn,
                detail: format!(
                    "{} at or over {full_percent} %: add a pool of four machines (Settings → Lake), \
                     then rebalance; every pool: {}",
                    full.join(", "),
                    lines.join(", ")
                ),
            });
        } else if !lines.is_empty() {
            out.push(Finding {
                check: "lake pools",
                outcome: Outcome::Pass,
                detail: format!("{} (warns at {full_percent} %)", lines.join(", ")),
            });
        }
        out
    }
}

#[cfg(test)]
#[path = "lake_pools_tests.rs"]
mod tests;
