//! Idle or prepared: ask where versions come from, prepare a new one outside
//! the window (package, images, space) and start when the moment comes.

use std::time::Duration;

use chrono::{DateTime, Utc};

use super::lake;
use super::order::apply_order;
use super::replica::{refuse, to_dump};
use super::{
    enter, finish, is_newer, outcome, AgentStep, CloudError, Host, Offer, Who, CHECK_EVERY,
    MAINTENANCE,
};
use crate::policy::{Mode, Orders};
use crate::state::{Available, ModulePackage, OutcomeKind, Phase, State, Target, TargetAgent};

/// Idle or with a prepared version: ask the cloud if due, and start if the
/// moment came.
pub(super) fn waiting(
    host: &dyn Host,
    s: &mut State,
    who: Who,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let orders = match who {
        Who::Service => host.orders(),
        Who::Person => Orders::default(),
    };
    let request = orders
        .request
        .as_ref()
        .map(|r| r.id.clone())
        .filter(|id| s.handled_request.as_deref() != Some(id));

    // Ask the cloud? Every hour, or if someone asks.
    let due = who == Who::Person
        || request.is_some()
        || s.last_check
            .is_none_or(|t| (now - t).to_std().unwrap_or_default() >= CHECK_EVERY);
    if due {
        check(host, s, now)?;
    }

    let Phase::Prepared { target } = s.phase.clone() else {
        // Nothing prepared: a request without a new version counts as handled.
        if let Some(id) = request {
            s.handled_request = Some(id);
            host.save(s)?;
        }
        return Ok(false);
    };

    if !should_start(host, s, who, &orders, &target, request.is_some(), now) {
        return Ok(false);
    }
    // The release's agent first (gap 6): the update is applied by the
    // agent it ships. Nothing is touched yet; the request stays unhandled,
    // so the new binary takes it from the state file.
    if let Some(agent) = &target.agent {
        match host.agent_step(agent) {
            AgentStep::Current => {}
            AgentStep::Restart => {
                tracing::info!(
                    version = %target.version,
                    agent = %agent.version,
                    "the agent restarts as the release's agent, which goes on with the update"
                );
                s.progress = Some(format!(
                    "the agent restarts as the release's agent {}",
                    agent.version
                ));
                host.save(s)?;
                return Ok(false);
            }
            AgentStep::Refused(why) => {
                if let Some(id) = request {
                    s.handled_request = Some(id);
                }
                s.phase = Phase::Idle;
                if !s.failed.contains(&target.version) {
                    s.failed.push(target.version.clone());
                }
                let o = outcome(
                    s,
                    OutcomeKind::Failed,
                    &target.version,
                    format!(
                        "the release's agent {} did not take over: {why}; the previous agent \
                         runs, nothing was changed",
                        agent.version
                    ),
                    now,
                );
                finish(host, s, o)?;
                return Ok(false);
            }
        }
    }
    if let Err(why) = to_dump(host) {
        if let Some(id) = request {
            s.handled_request = Some(id);
        }
        refuse(host, s, target, &why, false)?;
        return Ok(false);
    }
    let lake_apart = lake::planned(host, &target.version);
    if let Err(why) = host.role_backup_room(lake_apart) {
        no_room(host, s, target, request, &why, now)?;
        return Ok(false);
    }
    let reason = format!("updating to {}", target.version);
    let lasts = Duration::from_secs(orders.policy.max_drain_secs) + MAINTENANCE;
    if let Err(err) = host.maintenance(Some(&reason), lasts) {
        // Without maintenance there is no draining: it is retried next step.
        tracing::warn!("could not enter maintenance: {err}");
        return Ok(false);
    }
    tracing::info!(version = %target.version, "update starting: waiting for running work to finish");
    if let Some(id) = &request {
        s.handled_request = Some(id.clone());
    }
    enter(
        host,
        s,
        Phase::Draining {
            target,
            since: now,
            request,
        },
    )
}

/// The joined machines' role backups would not fit (checked before
/// anything stops): back to prepared, failed with the machine and the
/// bytes, tried again at the next start once there is room.
fn no_room(
    host: &dyn Host,
    s: &mut State,
    target: Target,
    request: Option<String>,
    why: &str,
    now: DateTime<Utc>,
) -> Result<(), String> {
    if let Some(id) = request {
        s.handled_request = Some(id);
    }
    let version = target.version.clone();
    s.phase = Phase::Prepared { target };
    let o = outcome(
        s,
        OutcomeKind::Failed,
        &version,
        format!("not updated: no room for a role backup: {why}"),
        now,
    );
    finish(host, s, o)
}

/// Whether the moment came: a person, an "Update now", or the automatic
/// policy inside its window. An urgent version (decision 0029: the index
/// marks it `urgent`, or the installed version was withdrawn) does not
/// wait for the window nor for a schedule due soon; it still needs the
/// automatic mode, no pause by an administrator and no failed attempt of
/// it here: what a person decided is never overridden.
fn should_start(
    host: &dyn Host,
    s: &State,
    who: Who,
    orders: &Orders,
    target: &Target,
    requested: bool,
    now: DateTime<Utc>,
) -> bool {
    match who {
        Who::Person => true,
        Who::Service if requested => true,
        Who::Service => {
            let p = &orders.policy;
            let urgent = s
                .available
                .as_ref()
                .is_some_and(|a| a.urgent && a.version == target.version);
            p.mode == Mode::Automatic
                && !p.paused
                && !s.failed.contains(&target.version)
                && (urgent || p.window.contains(now))
                && (urgent || nothing_scheduled(host, p.skip_if_scheduled_within_secs))
        }
    }
}

fn nothing_scheduled(host: &dyn Host, within: u64) -> bool {
    if within == 0 {
        return true;
    }
    match host.drain(Duration::from_secs(within)) {
        Ok(d) => d.scheduled_soon == 0,
        Err(_) => false,
    }
}

/// Ask the cloud and, if there is a new version, prepare it.
fn check(host: &dyn Host, s: &mut State, now: DateTime<Utc>) -> Result<(), String> {
    s.last_check = Some(now);
    let offer = match host.check_cloud(&s.installed_version) {
        Ok(offer) => offer,
        Err(CloudError::Rejected(m) | CloudError::Network(m)) => {
            tracing::warn!("cloud: {m}");
            s.warning = Some(m);
            host.save(s)?;
            return Ok(());
        }
    };
    s.warning = None;
    if s.support != offer.support {
        if let Some(support) = offer.support.as_ref().filter(|x| x.warns()) {
            tracing::warn!(
                version = %s.installed_version,
                status = ?support.status,
                update_to = support.update_to.as_deref().unwrap_or(""),
                "{}",
                support.describe(&s.installed_version)
            );
        }
        s.support = offer.support.clone();
    }
    let offer = installed_only(host, offer);
    // Never downgrade, even if the cloud gets it wrong.
    if !is_newer(&offer.version, &s.installed_version) {
        s.available = None;
        if matches!(s.phase, Phase::Prepared { .. }) {
            s.phase = Phase::Idle;
        }
        host.save(s)?;
        return Ok(());
    }
    s.available = Some(Available {
        version: offer.version.clone(),
        notes: offer.notes.clone(),
        urgent: offer.urgent,
    });
    // That same version already prepared: nothing to download.
    if let Phase::Prepared { target } = &s.phase {
        if target.version == offer.version
            && target.packages.iter().all(|p| p.path.exists())
            && target.agent.as_ref().is_none_or(|a| a.path.exists())
        {
            host.save(s)?;
            return Ok(());
        }
    }
    host.save(s)?;
    prepare(host, s, offer, now)
}

/// Of the offered version, only the modules installed now (decision 0003,
/// the amendment of 2026-11-23): one the installation has not added is
/// left alone; `qd module add` adds it. With nothing recorded (the first
/// install) or no module recorded, every module.
fn installed_only(host: &dyn Host, mut offer: Offer) -> Offer {
    let Ok(installed) = host.installed() else {
        return offer;
    };
    if installed.modules.is_empty() {
        return offer;
    }
    let has = |m: &str| installed.modules.contains_key(m);
    offer.modules.retain(|m, _| has(m));
    offer.packages.retain(|p| has(&p.module));
    offer
}

/// Check the space, download every module's package in the order they are
/// applied and pull the images; a failure leaves it idle, with nothing
/// touched.
fn prepare(host: &dyn Host, s: &mut State, offer: Offer, now: DateTime<Utc>) -> Result<(), String> {
    let prepare = || -> Result<(Vec<ModulePackage>, Option<TargetAgent>), String> {
        let order = apply_order(&offer.packages)?;
        host.free_space()?;
        let mut packages = Vec::with_capacity(order.len());
        for package in &order {
            let t = std::time::Instant::now();
            let path = host.download_package(&offer, package)?;
            tracing::info!(
                version = %offer.version,
                phase = "preparing",
                module = %package.module,
                duration_ms = super::millis(t),
                "package downloaded and checked"
            );
            packages.push(ModulePackage {
                module: package.module.clone(),
                path,
            });
        }
        host.check_packages(&packages)
            .map_err(|e| format!("{}: {e}", offer.version))?;
        let t = std::time::Instant::now();
        host.pull_images(&offer)?;
        tracing::info!(
            version = %offer.version,
            phase = "preparing",
            duration_ms = super::millis(t),
            "images pulled"
        );
        let agent = match &offer.agent {
            Some(a) => {
                let t = std::time::Instant::now();
                let path = host.download_agent(a)?;
                tracing::info!(
                    version = %offer.version,
                    phase = "preparing",
                    agent = %a.version,
                    duration_ms = super::millis(t),
                    "the release's agent downloaded and checked"
                );
                Some(TargetAgent {
                    version: a.version.clone(),
                    sha256: a.sha256.clone(),
                    path,
                })
            }
            None => None,
        };
        Ok((packages, agent))
    };
    match prepare() {
        Ok((packages, agent)) => {
            tracing::info!(version = %offer.version, "new version prepared");
            s.phase = Phase::Prepared {
                target: Target {
                    version: offer.version,
                    modules: offer.modules,
                    packages,
                    notes: offer.notes,
                    agent,
                },
            };
            host.save(s)
        }
        Err(err) => {
            s.phase = Phase::Idle;
            let o = outcome(
                s,
                OutcomeKind::Failed,
                &offer.version,
                format!("could not prepare: {err}"),
                now,
            );
            finish(host, s, o)
        }
    }
}
