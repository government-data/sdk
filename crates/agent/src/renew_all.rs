//! `qd renew` (2026-12-11): every certificate the installation holds
//! renewed now, not only the agent's own: the agent's certificate for the
//! `internal` entry point here, and every machine's (the master's, which
//! its node keeps in the core's `node` container, and every joined
//! machine's) through the core (`POST /updater/v1/machines/renew`, feature
//! `machine-renew`), which hands each machine's node agent the request at
//! its next ask, within a minute. Then it waits, reporting each machine as
//! its renewed certificate is in use, for at most `--timeout` minutes.
//!
//! A machine whose certificate before its last renewal is still in its
//! grace (core migration 0051: ten minutes) is left as it is: a second
//! renewal would drop the certificate its services may still present. A
//! joined machine that is offline, or whose node agent reports nothing
//! (older), is not asked. Refused while an update is under way.
//! `--agent-only` is the command as it was: the agent's certificate, when
//! due or with `--force` now.

use std::time::Duration;

use serde::Deserialize;

/// How often the machines are looked at while waiting.
pub const POLL: Duration = Duration::from_secs(10);
/// The wait when none is given.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The longest wait taken.
pub const MOST_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// One machine of the core's answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Line {
    pub name: String,
    pub role: String,
    #[serde(default)]
    pub serial: Option<String>,
    #[serde(default)]
    pub next_serial: Option<String>,
    /// `asked`, `grace`, `offline`, `legacy`, `agent` or `none`.
    pub renewal: String,
    #[serde(default)]
    pub requested_at: Option<String>,
    #[serde(default)]
    pub grace_until: Option<String>,
}

/// The core's `machines/renew` route.
pub trait Machines {
    /// `GET`: every approved machine; `None` from a core without the route.
    fn look(&self) -> Result<Option<Vec<Line>>, String>;
    /// `POST`: every machine that may be asked, asked; the same answer.
    fn ask(&self) -> Result<Vec<Line>, String>;
}

/// The agent's own certificate.
pub trait OwnCertificate {
    /// Its serial now.
    fn serial(&self) -> Result<String, String>;
    /// Renewed now when nothing else holds the agent's lock; else the
    /// running service asked to renew it at its next round. Whether it was
    /// renewed here (`true`) or asked of the service.
    fn renew(&self) -> Result<bool, String>;
}

/// How it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// Every certificate asked is renewed (or in its grace).
    Done,
    /// One was not: offline, refused, or not within the wait.
    Partly,
}

/// The `--timeout` minutes, bounded.
pub fn timeout(minutes: Option<&str>) -> Result<Duration, String> {
    match minutes {
        None => Ok(DEFAULT_TIMEOUT),
        Some(m) => match m.parse::<u64>() {
            Ok(m) if m > 0 => Ok(Duration::from_secs(m * 60).min(MOST_TIMEOUT)),
            _ => Err(format!("--timeout needs minutes above 0, not {m:?}")),
        },
    }
}

fn row(name: &str, text: &str) -> String {
    format!("{name:<16}{text}")
}

/// Whether a machine asked has its renewed certificate: in use (another
/// serial), or kept as its next one (a held machine takes it at its
/// service's next restart).
fn renewed(before: &Line, now: &Line) -> Option<String> {
    if now.renewal == "asked" {
        return None;
    }
    let was = before.serial.as_deref().unwrap_or("-");
    if now.serial != before.serial {
        return Some(format!(
            "renewed: certificate {was} → {}",
            now.serial.as_deref().unwrap_or("-")
        ));
    }
    now.next_serial.as_ref().map(|next| {
        format!("renewed: certificate {next} kept as the next one (taken at its next restart)")
    })
}

/// Everything, with `sleep` between looks, `say` for each line.
pub fn run(
    machines: &dyn Machines,
    own: &dyn OwnCertificate,
    wait: Duration,
    sleep: &mut dyn FnMut(Duration),
    say: &mut dyn FnMut(String),
) -> Result<Ended, String> {
    let Some(before) = machines.look()? else {
        say(row(
            "agent",
            "this core does not ask the machines to renew (no machine-renew): only the \
             agent's certificate",
        ));
        return own_only(own, wait, sleep, say);
    };
    let own_before = start_own(&before, own, say)?;
    let (waiting, mut ended) = ask_all(machines, &before, say)?;
    if wait_all(machines, own, waiting, own_before, wait, sleep, say)? == Ended::Partly {
        ended = Ended::Partly;
    }
    Ok(ended)
}

/// The agent's own renewed, unless in its grace; its serial before when
/// the running service was asked to.
fn start_own(
    before: &[Line],
    own: &dyn OwnCertificate,
    say: &mut dyn FnMut(String),
) -> Result<Option<String>, String> {
    let agent_line = before.iter().find(|l| l.role == "updater");
    if let Some(until) = agent_line.and_then(|l| l.grace_until.as_deref()) {
        say(row(
            "agent",
            &format!("kept: renewed a moment ago, its certificate before passes until {until}"),
        ));
        return Ok(None);
    }
    let serial = own.serial()?;
    if own.renew()? {
        say(row(
            "agent",
            &format!("renewed: certificate {serial} → {}", own.serial()?),
        ));
        return Ok(None);
    }
    say(row(
        "agent",
        "asked of the running service (its next round, within a minute)",
    ));
    Ok(Some(serial))
}

/// Every machine that may be asked, asked; each said; the ones asked (as
/// they were before) and whether one was left out.
fn ask_all(
    machines: &dyn Machines,
    before: &[Line],
    say: &mut dyn FnMut(String),
) -> Result<(Vec<Line>, Ended), String> {
    let asked = machines.ask()?;
    let mut ended = Ended::Done;
    let mut waiting: Vec<Line> = Vec::new();
    for l in asked.iter().filter(|l| l.role != "updater") {
        let was = before.iter().find(|b| b.name == l.name).unwrap_or(l);
        let text = match l.renewal.as_str() {
            "asked" => {
                waiting.push(was.clone());
                "asked: its node renews at its next ask".to_string()
            }
            "grace" => format!(
                "kept: renewed a moment ago, its certificate before passes until {}",
                l.grace_until.as_deref().unwrap_or("-")
            ),
            "offline" => {
                ended = Ended::Partly;
                "not asked: offline (its node has not called the core in three minutes)".into()
            }
            "legacy" => {
                ended = Ended::Partly;
                "not asked: its node agent reports nothing (older than this core): it renews \
                 on its own schedule"
                    .into()
            }
            other => {
                ended = Ended::Partly;
                format!("not asked ({other})")
            }
        };
        say(row(&l.name, &text));
    }
    Ok((waiting, ended))
}

/// Looks every [`POLL`] until each machine asked and the agent (asked of
/// the service) has its renewed certificate, or `wait` is over.
fn wait_all(
    machines: &dyn Machines,
    own: &dyn OwnCertificate,
    mut waiting: Vec<Line>,
    mut own_before: Option<String>,
    wait: Duration,
    sleep: &mut dyn FnMut(Duration),
    say: &mut dyn FnMut(String),
) -> Result<Ended, String> {
    let mut ended = Ended::Done;
    let mut left = wait;
    while (!waiting.is_empty() || own_before.is_some()) && !left.is_zero() {
        let step = POLL.min(left);
        sleep(step);
        left -= step;
        if let Some(was) = &own_before {
            if let Ok(now) = own.serial() {
                if &now != was {
                    say(row("agent", &format!("renewed: certificate {was} → {now}")));
                    own_before = None;
                }
            }
        }
        if waiting.is_empty() {
            continue;
        }
        let now = match machines.look() {
            Ok(Some(now)) => now,
            Ok(None) => return Err("the core stopped answering machines/renew".into()),
            // Asked again at the next look.
            Err(_) => continue,
        };
        waiting.retain(|was| match now.iter().find(|l| l.name == was.name) {
            None => {
                say(row(&was.name, "gone: no longer an approved machine"));
                false
            }
            Some(l) => match renewed(was, l) {
                Some(text) => {
                    say(row(&l.name, &text));
                    false
                }
                None if l.renewal != "asked" => {
                    say(row(
                        &l.name,
                        "not renewed: the request ended (30 minutes) without a renewal",
                    ));
                    ended = Ended::Partly;
                    false
                }
                None => true,
            },
        });
    }
    let minutes = wait.as_secs() / 60;
    if own_before.is_some() {
        ended = Ended::Partly;
        say(row(
            "agent",
            &format!(
                "not renewed within {minutes} min: the service renews it at its next round \
                 (journalctl -u government-data-agent)"
            ),
        ));
    }
    for l in &waiting {
        ended = Ended::Partly;
        say(row(
            &l.name,
            &format!(
                "not renewed within {minutes} min: still asked; its node renews at its next \
                 ask (journalctl -u qd-node on it)"
            ),
        ));
    }
    Ok(ended)
}

/// A core without the route: the agent's own, now.
fn own_only(
    own: &dyn OwnCertificate,
    wait: Duration,
    sleep: &mut dyn FnMut(Duration),
    say: &mut dyn FnMut(String),
) -> Result<Ended, String> {
    let serial = own.serial()?;
    if own.renew()? {
        say(row(
            "agent",
            &format!("renewed: certificate {serial} → {}", own.serial()?),
        ));
        return Ok(Ended::Done);
    }
    let mut left = wait;
    while !left.is_zero() {
        let step = POLL.min(left);
        sleep(step);
        left -= step;
        let now = own.serial()?;
        if now != serial {
            say(row(
                "agent",
                &format!("renewed: certificate {serial} → {now}"),
            ));
            return Ok(Ended::Done);
        }
    }
    say(row("agent", "not renewed in time by the running service"));
    Ok(Ended::Partly)
}

#[cfg(test)]
#[path = "renew_all_tests.rs"]
mod tests;
