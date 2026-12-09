//! The joined machines following a version (gap 5 of the update tests,
//! 2026-12-09): a machine of a role (a lake, a Trino worker) runs its
//! role's services from what the core hands it, and takes a new version
//! within a minute of the master telling the core its modules. The version
//! is not Updated until every approved machine of a role an installed
//! module declares runs it healthy; going back waits the same way for the
//! machines to follow back.
//!
//! What the core says of each machine (`GET /updater/v1/machines/rollout`):
//!
//! - `current`: it runs the version, every module healthy;
//! - `updating`: not yet (waited for, up to the policy's
//!   `machines_timeout_secs`, 10 minutes);
//! - `failed`: it brought the version up and a module is not healthy: the
//!   update fails at once;
//! - `offline`: no call in three minutes: after a first grace of three
//!   minutes (the core itself may just have restarted), it fails;
//! - `legacy`: its qd-node is older than this core and does not report: it
//!   takes the version at its round of hours. It is not waited for; the
//!   outcome says so.
//!
//! A machine that is not required (draining: being taken out) never blocks;
//! what is wrong with it is told. A core that does not say (no
//! `role-rollout` feature) is not waited for either.

use std::time::Duration;

use chrono::{DateTime, Utc};

use super::Host;
use crate::state::State;

/// How often the core is asked while machines follow.
pub const MACHINES_POLL: Duration = Duration::from_secs(10);
/// How long a machine that does not report is waited for before it counts
/// as offline or older (the core's memory is empty after its restart).
pub const MACHINES_GRACE: Duration = Duration::from_secs(180);

/// Where a machine stands, as the core says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachineState {
    Current,
    Updating,
    Failed(String),
    Legacy,
    Offline,
    /// A state this agent does not know: waited for as `updating`.
    Other(String),
}

impl MachineState {
    pub fn parse(state: &str, detail: Option<String>) -> Self {
        match state {
            "current" => Self::Current,
            "updating" => Self::Updating,
            "failed" => Self::Failed(detail.unwrap_or_else(|| "not healthy".into())),
            "legacy" => Self::Legacy,
            "offline" => Self::Offline,
            other => Self::Other(other.into()),
        }
    }
}

/// A joined machine of a role an installed module declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub name: String,
    pub role: String,
    /// Approved: it must follow. Draining: it only tells.
    pub required: bool,
    pub state: MachineState,
}

/// Wait until every required machine runs the installed version, from
/// `since` for at most `timeout`. What is not waited for but worth
/// telling (an older qd-node, a draining machine) is returned; an error
/// says which machine does not follow and why.
pub(super) fn wait_machines(
    host: &dyn Host,
    s: &mut State,
    since: DateTime<Utc>,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    loop {
        let waited = (host.now() - since).to_std().unwrap_or_default();
        let graced = waited >= MACHINES_GRACE;
        let machines = match host.machines() {
            Ok(None) => {
                tracing::info!(
                    "the core does not say what the joined machines run: not waited for"
                );
                return Ok(Vec::new());
            }
            Ok(Some(machines)) => machines,
            Err(err) => {
                tracing::warn!("could not ask what the joined machines run: {err}");
                if waited >= timeout {
                    return Err(format!(
                        "could not tell whether the joined machines run it: {err}"
                    ));
                }
                host.wait(MACHINES_POLL);
                continue;
            }
        };
        let mut waiting = Vec::new();
        let mut told = Vec::new();
        for m in &machines {
            let who = format!("{} ({})", m.name, m.role);
            match (&m.state, m.required) {
                (MachineState::Current, _) => {}
                (MachineState::Failed(why), true) => {
                    return Err(format!("machine {who} does not run it healthy: {why}"))
                }
                (MachineState::Failed(why), false) => {
                    told.push(format!("{who}, draining, is not healthy: {why}"))
                }
                (MachineState::Legacy | MachineState::Offline, _) if !graced => {
                    waiting.push(format!("{who}: no report yet"))
                }
                (MachineState::Legacy, _) => told.push(format!(
                    "{who} runs a qd-node that does not report: it takes the version at its \
                     next round (up to 6 h); replace its qd-node"
                )),
                (MachineState::Offline, true) => {
                    return Err(format!(
                        "machine {who} has not called the core in 3 minutes: is it up?"
                    ))
                }
                (MachineState::Offline, false) => told.push(format!("{who}, draining, is offline")),
                (_, true) => waiting.push(who),
                (_, false) => told.push(format!("{who}, draining, does not run it yet")),
            }
        }
        if waiting.is_empty() {
            for t in &told {
                tracing::warn!("{t}");
            }
            return Ok(told);
        }
        if waited >= timeout {
            return Err(format!(
                "not every joined machine runs it within {} min: {}",
                timeout.as_secs() / 60,
                waiting.join(", ")
            ));
        }
        let progress = format!("waiting for the joined machines: {}", waiting.join(", "));
        if s.progress.as_deref() != Some(progress.as_str()) {
            tracing::info!("{progress}");
            s.progress = Some(progress);
            host.save(s)?;
        }
        host.wait(MACHINES_POLL);
    }
}
