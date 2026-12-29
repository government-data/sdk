//! An update's state machine.
//!
//! Each step looks at the stored phase, does **one** thing and stores the
//! next phase before going on. What touches the world (the cloud, the API,
//! Docker, the files) goes through [`Host`], so each case is tested without
//! Docker.
//!
//! The order, and why:
//!
//! 1. **Prepare** (outside the window, without touching what runs): download
//!    the package and check it, pull the images by digest, check the space.
//! 2. **Wait for the moment**: an "Update now", or the automatic window.
//! 3. **Drain**: maintenance; wait until nothing is running. If it does not
//!    empty in time it is postponed without touching anything.
//! 4. **Back up** and check the backup. If it fails, nothing is touched. A
//!    volume backed up by a replica in sync is not copied; with no replica
//!    it is dumped as any critical piece; a replica not in sync refuses
//!    the update, asked here and before maintenance. A critical volume of
//!    a role's service is dumped on the role's own machines, and the
//!    backup waits until each of them checked it.
//! 5. **Apply**: keep the current package, put the new one, upgrade the
//!    database when its PostgreSQL major changes (dump and reload on a new
//!    volume, the old one kept to go back to), bring it up.
//! 6. **Verify** that the expected version answers, every module of the
//!    master is healthy, and every joined machine runs it healthy
//!    ([`machines`]).
//! 7. If not: **go back** to the previous package on the same database (the
//!    migrations only add); if that fails too, **restore** the backup; if
//!    that fails too, **critical**, and it warns.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::policy::Orders;
use crate::state::{ModulePackage, Modules, Outcome, OutcomeKind, Phase, State, Support};

mod apply;
mod drain;
mod lake;
mod machines;
mod order;
mod prepare;
mod recover;
mod replica;
mod role_backup;

use apply::{apply, verify};
use drain::{back_up, drain};
pub use lake::{LakeAction, LakePoint, APART_WITHIN, LAKE_POLL, REVERT_WITHIN};
pub use machines::{Machine, MachineState, MACHINES_GRACE, MACHINES_POLL};
pub use order::apply_order;
use prepare::waiting;
pub use recover::retry_restore;
use recover::{restore, roll_back};
pub use replica::{Replica, ReplicaState};
pub use role_backup::{RoleBackup, ROLE_BACKUP_POLL};

/// What the cloud offers this installation: a platform version and its
/// modules (decision 0003).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub modules: Modules,
    /// One package per module.
    pub packages: Vec<OfferedPackage>,
    pub notes: String,
    /// The registry's temporary credential (host, user, token).
    pub registry: Option<(String, String, String)>,
    /// The update agent the version ships for this machine's architecture
    /// (gap 6); none when it ships none (or none for this architecture).
    pub agent: Option<OfferedAgent>,
    /// It does not wait for the window (decision 0029): the offered
    /// version is `urgent`, or the installed one was withdrawn.
    pub urgent: bool,
    /// What the index says of the installed version; none when it does
    /// not list it.
    pub support: Option<Support>,
}

/// The release's agent binary for this machine, as the cloud offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedAgent {
    pub version: String,
    /// The release bucket's key.
    pub key: String,
    /// Its SHA-256, which the host checks before keeping it.
    pub sha256: String,
}

/// What the agent does with the release's agent when the moment of an
/// update comes (gap 6 of the update tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentStep {
    /// It runs that agent already (or keeps itself: an older one, or a
    /// layout that cannot replace itself): the update goes on.
    Current,
    /// It put the release's agent in its place and stops, so that its
    /// service starts the new binary, which goes on from the state file.
    Restart,
    /// That agent did not start here (it went back to itself): the update
    /// fails, nothing changed.
    Refused(String),
}

/// A module's package, as the cloud offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedPackage {
    pub module: String,
    /// Where the host fetches it from (the release bucket's key).
    pub key: String,
    /// Its SHA-256, which the host checks before keeping it.
    pub sha256: String,
    /// The capabilities the module provides and requires: a module is
    /// applied after those that provide what it requires.
    pub provides: Vec<String>,
    pub requires: Vec<String>,
}

/// Why the cloud did not offer a version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudError {
    /// It said no: it warns and does not retry right away.
    Rejected(String),
    /// It could not be reached: it is retried.
    Network(String),
}

/// What still runs (from `GET /internal/drain`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Drain {
    pub drained: bool,
    pub running: u64,
    pub deploying: u64,
    pub scheduled_soon: u64,
}

/// What is installed now: the platform version and its modules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub version: String,
    pub modules: Modules,
}

/// The world: the cloud, the API, Docker and the files.
pub trait Host {
    fn now(&self) -> DateTime<Utc>;
    fn wait(&self, d: Duration);
    /// Store the state (and tell the API, if it answers).
    fn save(&self, s: &State) -> Result<(), String>;

    fn check_cloud(&self, installed_version: &str) -> Result<Offer, CloudError>;
    /// Tell the cloud how it ended (to brake a version that fails in several
    /// installations). If it does not answer, it does not matter.
    fn report_to_cloud(&self, outcome: &Outcome);
    /// Tell the cloud an update was refused because a replica that backs
    /// up a critical volume is not in sync (`replica_refused`). If it does
    /// not answer, it does not matter.
    fn report_replica_refused(&self, outcome: &Outcome);

    fn free_space(&self) -> Result<(), String>;
    /// Whether the joined machines have room for the role backups the
    /// update takes (the machine holding the lake: the lake's dump), asked
    /// before maintenance; the reason names the machine and the bytes.
    /// Not known: it goes ahead (each machine checks again before it
    /// stops anything). `lake_apart`: a copy of the DRBD lake is to be
    /// kept apart instead of dumping the lake, so the lake's dump needs no
    /// room.
    fn role_backup_room(&self, _lake_apart: bool) -> Result<(), String> {
        Ok(())
    }
    /// How the core would keep the lake under DRBD for an update now
    /// ([`LakePoint`]); [`LakePoint::None`] when it does not say.
    fn lake_point(&self) -> Result<LakePoint, String> {
        Ok(LakePoint::None)
    }
    /// Ask the core to keep, read, release or revert the update `id`'s
    /// rollback point of the lake ([`lake`]); [`LakePoint::None`] from a
    /// core without it.
    fn lake_rollback(&self, _id: &str, _action: LakeAction) -> Result<LakePoint, String> {
        Ok(LakePoint::None)
    }
    /// Download one module's package of `offer` and check its SHA-256;
    /// returns where it was left.
    fn download_package(&self, offer: &Offer, package: &OfferedPackage) -> Result<PathBuf, String>;
    /// Pull the images by digest (with the offer's credential).
    fn pull_images(&self, offer: &Offer) -> Result<(), String>;
    /// Whether the downloaded `packages` of one version agree with each
    /// other: the agent refuses a module requiring a capability at a
    /// version its provider in that version carries at another (decision
    /// 0011's Trino lockstep: query-trino's Trino release must be
    /// engine-trino's), naming both. By default they do.
    fn check_packages(&self, _packages: &[ModulePackage]) -> Result<(), String> {
        Ok(())
    }
    /// Download the release's agent binary and check its SHA-256; returns
    /// where it was left.
    fn download_agent(&self, agent: &OfferedAgent) -> Result<PathBuf, String> {
        Err(format!(
            "this host does not take the release's agent {}",
            agent.version
        ))
    }
    /// Take the release's agent, before the update starts.
    fn agent_step(&self, _agent: &crate::state::TargetAgent) -> AgentStep {
        AgentStep::Current
    }
    /// Whether the agent stops now for its service to start the new
    /// binary ([`AgentStep::Restart`]).
    fn restart_requested(&self) -> bool {
        false
    }

    /// The API's policy and request. Without the API (or an old one),
    /// approval and no request: nothing is done by itself.
    fn orders(&self) -> Orders;
    /// `Some(reason)` enters (or renews) maintenance for `lasts`; `None`
    /// leaves it.
    fn maintenance(&self, reason: Option<&str>, lasts: Duration) -> Result<(), String>;
    fn drain(&self, horizon: Duration) -> Result<Drain, String>;

    fn installed(&self) -> Result<Installed, String>;
    /// Every installed module's critical volume whose backup is a replica,
    /// with what the core says of it (none: nothing is backed up that way).
    fn replicas(&self) -> Result<Vec<Replica>, String>;
    /// Back up the database and the keys, and check the backup. A volume
    /// whose backup is a replica is not copied, unless it is in `dump`:
    /// those with no replica (`no_replica`), dumped and checked too.
    fn back_up(&self, dump: &[Replica]) -> Result<PathBuf, String>;
    /// Ask the core for the backup, under the master's backup `id`, of
    /// every critical volume of a role's service (decision 0020), dumped on
    /// the role's own machines, and say where it stands. Asked again with
    /// the same id it is the same request. [`RoleBackup::NotNeeded`] when
    /// no installed module has such a volume; `dump` says which volumes
    /// backed up by a replica have none.
    fn role_backup(&self, id: &str, dump: &[Replica]) -> Result<RoleBackup, String>;
    /// Copy the files of `module`'s installed package.
    fn save_package(&self, module: &str, version: &str) -> Result<(PathBuf, Vec<String>), String>;
    /// The files a package carries.
    fn manifest(&self, package: &Path) -> Result<Vec<String>, String>;
    /// Remove `remove` from `module`'s files and put `package`'s.
    fn put_package(&self, module: &str, package: &Path, remove: &[String]) -> Result<(), String>;
    /// Put `version` with every one of its modules' images.
    fn put_version(&self, version: &str, modules: &Modules) -> Result<(), String>;
    /// What `module`'s new package asks for (its secret files, database
    /// and OIDC clients, decision 0009) in place before it starts; running
    /// it twice changes nothing.
    fn provision(&self, module: &str) -> Result<(), String>;
    fn start(&self) -> Result<(), String>;
    /// That it answers; with `version`, that government-data answers that
    /// version (its own module's, decision 0014).
    fn healthy(&self, version: Option<&str>) -> Result<(), String>;
    /// Where each joined machine of a role an installed module declares
    /// stands against the installed version, as the core says it
    /// ([`machines`]); `None` when the core does not say (an older one).
    fn machines(&self) -> Result<Option<Vec<Machine>>, String> {
        Ok(None)
    }
    /// Each machine role an installed module declares that the core could
    /// not be told, with why (`lake-rustfs's role lake: …`): its machines
    /// get nothing of the module, so the version is not Updated. By
    /// default none.
    fn untold_roles(&self) -> Vec<String> {
        Vec::new()
    }
    fn restore_database(&self, backup: &Path) -> Result<(), String>;
    /// The core's own module started alone, after its database was
    /// restored and before any other module: the lake's copy kept apart
    /// takes the lake back through it before anything else writes to the
    /// lake. By default nothing to start.
    fn start_core(&self) -> Result<(), String> {
        Ok(())
    }
    /// The lake is back on the copy kept apart, a machine at another
    /// address: the modules' names of the other machines (`qd-lake`)
    /// written again before they start, else they would start on the old
    /// holder's address. By default nothing to write.
    fn lake_moved(&self) {}
    /// After `version`'s packages and modules were put and before anything
    /// is provisioned or started: when the PostgreSQL major the core's new
    /// package declares is newer than its data's, the data dumped from the
    /// old server and loaded into the new one on a volume of its own,
    /// checked, then switched to (the old volume kept untouched, to go back
    /// to); `previous` are the modules running before. What it did, in
    /// words; `None` when nothing needed it. A failure leaves the data
    /// where it was. By default nothing is needed.
    fn upgrade_database(
        &self,
        _version: &str,
        _previous: &Modules,
        _target: &Modules,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// What the database's upgrade or going back during the update to
    /// `version` did, for its outcome; `None` when neither happened.
    fn database_note(&self, _version: &str) -> Option<String> {
        None
    }
    /// The new package's commands, in the system.
    fn install_commands(&self) -> Result<(), String>;
    /// The failing containers' last lines gathered since it was last
    /// asked (on the master when a start or a health check failed, from a
    /// joined machine's report), one block each, already bounded and
    /// masked; asking empties them. A failed outcome ends with them.
    fn failure_logs(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Who asks for the step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// The service: it follows the policy, the window and the failed versions.
    Service,
    /// A person on the server, now.
    Person,
}

/// How often the cloud is asked.
pub const CHECK_EVERY: Duration = Duration::from_secs(3600);
/// How long maintenance is renewed on each long step.
const MAINTENANCE: Duration = Duration::from_secs(2 * 3600);
/// How often to look whether what runs finished.
const DRAIN_POLL: Duration = Duration::from_secs(10);
/// A waiting line is logged at most this often.
const QUIET: Duration = Duration::from_secs(30);
/// The longest outcome detail: the core keeps this much of it in its
/// history, and its mail quotes it.
pub const DETAIL_MAX: usize = 4000;
/// The most of it the summary (before the containers' lines) takes.
const SUMMARY_MAX: usize = 1500;

/// Milliseconds since `t`, for a log line's `duration_ms`.
pub(crate) fn millis(t: std::time::Instant) -> u64 {
    u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// `summary` then each block of `logs` after a blank line, within
/// [`DETAIL_MAX`] characters: the summary first (cut at its end when
/// longer than [`SUMMARY_MAX`]), then the blocks sharing what is left,
/// each keeping its first line (which container) and its last lines.
pub fn with_logs(summary: &str, logs: &[String]) -> String {
    let mut out: String = if summary.chars().count() > SUMMARY_MAX {
        let mut s: String = summary.chars().take(SUMMARY_MAX - 1).collect();
        s.push('…');
        s
    } else {
        summary.to_string()
    };
    let logs: Vec<&String> = logs.iter().filter(|l| !l.trim().is_empty()).collect();
    if logs.is_empty() {
        return out;
    }
    let left = DETAIL_MAX.saturating_sub(out.chars().count());
    let each = (left / logs.len()).saturating_sub(2);
    for block in logs {
        out.push_str("\n\n");
        out.push_str(&fit_block(block, each));
    }
    out
}

/// A block within `max` characters: its first line, then its last lines.
fn fit_block(block: &str, max: usize) -> String {
    if block.chars().count() <= max {
        return block.to_string();
    }
    let (head, body) = block.split_once('\n').unwrap_or((block, ""));
    let room = max.saturating_sub(head.chars().count() + 2);
    let mut kept: Vec<&str> = Vec::new();
    let mut size = 0;
    for line in body.lines().rev() {
        let n = line.chars().count() + 1;
        if size + n > room {
            break;
        }
        size += n;
        kept.push(line);
    }
    kept.reverse();
    format!("{head}\n…\n{}", kept.join("\n"))
}

/// A version as semantic versioning reads it (a leading `v` allowed), or
/// `None`. Pre-releases and build metadata are part of it.
pub fn parse_version(v: &str) -> Option<semver::Version> {
    semver::Version::parse(v.trim().trim_start_matches('v')).ok()
}

/// How `a` stands to `b` by semantic versioning's precedence (build
/// metadata does not count; a pre-release comes before its release), or
/// `None` when either does not parse. The one comparison of the downgrade
/// guards: the engine's, the cloud's offer and the agent's own.
pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    Some(parse_version(a)?.cmp_precedence(&parse_version(b)?))
}

/// Whether `offered` is newer than `current`. A version that does not
/// parse, on either side, is never newer: nothing is taken over it.
pub fn is_newer(offered: &str, current: &str) -> bool {
    compare_versions(offered, current) == Some(std::cmp::Ordering::Greater)
}

fn difference(a: &[String], b: &[String]) -> Vec<String> {
    a.iter().filter(|x| !b.contains(x)).cloned().collect()
}

/// One step. Returns whether to go on at once (the phase changed to one with
/// something to do) or the next round can wait.
pub fn step(host: &dyn Host, s: &mut State, who: Who) -> Result<bool, String> {
    let now = host.now();
    let phase = s.phase.clone();
    match phase {
        Phase::Idle | Phase::Prepared { .. } => waiting(host, s, who, now),
        Phase::Draining {
            target,
            since,
            request,
        } => drain(host, s, who, target, since, request),
        Phase::BackingUp { target, request } => back_up(host, s, target, request),
        Phase::Applying {
            target,
            previous,
            backup,
        } => apply(host, s, target, previous, backup),
        Phase::Verifying {
            target,
            previous,
            backup,
        } => verify(host, s, target, previous, backup),
        Phase::RollingBack {
            target,
            previous,
            backup,
            reason,
        } => roll_back(host, s, target, previous, backup, reason),
        Phase::Restoring {
            target,
            previous,
            backup,
            reason,
        } => restore(host, s, target, previous, backup, reason),
        Phase::Critical { .. } => Ok(false),
    }
}

fn enter(host: &dyn Host, s: &mut State, phase: Phase) -> Result<bool, String> {
    let now = host.now();
    let ended = s.phase.name();
    let lasted = s
        .phase_since
        .map_or(0, |t| (now - t).num_milliseconds().max(0));
    let version = phase
        .target()
        .map(|t| t.version.clone())
        .unwrap_or_default();
    let next = phase.name();
    if matches!(phase, Phase::RollingBack { .. } | Phase::Restoring { .. }) {
        tracing::warn!(
            version = %version,
            phase = next,
            ended,
            duration_ms = lasted,
            "update phase {next} begins ({ended} took {lasted} ms)"
        );
    } else {
        tracing::info!(
            version = %version,
            phase = next,
            ended,
            duration_ms = lasted,
            "update phase {next} begins ({ended} took {lasted} ms)"
        );
    }
    s.phase = phase;
    s.phase_since = Some(now);
    s.progress = None;
    host.save(s)?;
    Ok(true)
}

fn finish(host: &dyn Host, s: &mut State, mut outcome: Outcome) -> Result<(), String> {
    let terminal = matches!(
        outcome.kind,
        OutcomeKind::Updated
            | OutcomeKind::RolledBack
            | OutcomeKind::Restored
            | OutcomeKind::Critical
    );
    // The failing containers' last lines end a failed outcome; asked
    // anyway so none is left for the next attempt.
    let logs = host.failure_logs();
    // The lake's copy kept apart reconnects, unless it went critical; the
    // path the lake took ends the summary.
    if outcome.kind != OutcomeKind::Postponed {
        if let Some(lake) = lake::end(host, s, outcome.kind) {
            outcome.detail = format!("{}\n{lake}", outcome.detail);
        }
    }
    if !matches!(outcome.kind, OutcomeKind::Updated | OutcomeKind::Postponed) {
        outcome.detail = with_logs(&outcome.detail, &logs);
    }
    let lasted = s
        .phase_since
        .map_or(0, |t| (host.now() - t).num_milliseconds().max(0));
    let (version, kind, detail) = (&outcome.version, outcome.kind, &outcome.detail);
    let from = &outcome.from;
    match log_level(kind) {
        tracing::Level::ERROR => {
            tracing::error!(version = %version, from = %from, phase = "done", kind = ?kind, duration_ms = lasted, "{detail}")
        }
        tracing::Level::WARN => {
            tracing::warn!(version = %version, from = %from, phase = "done", kind = ?kind, duration_ms = lasted, "{detail}")
        }
        _ => {
            tracing::info!(version = %version, from = %from, phase = "done", kind = ?kind, duration_ms = lasted, "{detail}")
        }
    }
    s.last = Some(outcome.clone());
    s.phase_since = Some(host.now());
    s.progress = None;
    host.save(s)?;
    if terminal {
        host.report_to_cloud(&outcome);
    }
    Ok(())
}

/// The level an outcome is logged at: a success or a postponement is
/// information; going back, a failure or a refusal is a warning; needing a
/// person is an error.
fn log_level(kind: OutcomeKind) -> tracing::Level {
    match kind {
        OutcomeKind::Updated | OutcomeKind::Postponed => tracing::Level::INFO,
        OutcomeKind::RolledBack | OutcomeKind::Restored | OutcomeKind::Failed => {
            tracing::Level::WARN
        }
        OutcomeKind::Critical => tracing::Level::ERROR,
    }
}

fn outcome(
    s: &State,
    kind: OutcomeKind,
    version: &str,
    detail: String,
    at: DateTime<Utc>,
) -> Outcome {
    Outcome {
        kind,
        version: version.into(),
        from: s.installed_version.clone(),
        detail,
        at,
    }
}

/// Leave maintenance, insisting a little: the API may be finishing its
/// start-up. If it cannot, maintenance expires by itself.
fn leave_maintenance(host: &dyn Host) {
    for _ in 0..5 {
        match host.maintenance(None, Duration::ZERO) {
            Ok(()) => return,
            Err(e) => {
                tracing::warn!("could not leave maintenance: {e}");
                host.wait(Duration::from_secs(5));
            }
        }
    }
}

/// Go on until there is nothing left to do now.
pub fn advance(host: &dyn Host, s: &mut State, who: Who) -> Result<(), String> {
    // A cap in case something loops back on itself: no path has this many
    // phases.
    for _ in 0..20 {
        if !step(host, s, who)? {
            return Ok(());
        }
    }
    Err("the update did not advance after 20 steps".into())
}

#[cfg(test)]
mod tests;
