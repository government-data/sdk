//! `government-data-agent install`: the first platform version of an
//! installation (decision 0004 point 2), as steps that survive a crash, its
//! progress in `updater/install.json` ([`progress`]):
//!
//! 1. **Choose**: the version from the verified index (`--version`, or the
//!    newest that reaches the installation).
//! 2. **Prepare**: every package downloaded and checked, every image
//!    pulled, and only then each package put and the version put (which
//!    writes `installed.json`).
//! 3. **Start**: the modules that need nothing from the core started, each
//!    provisioned first when its manifest asks for secrets (decision 0009).
//! 4. **Provision**: once the internal certificate exists, government-data is
//!    told the installed modules and handed the registry's token, as the
//!    service's round does (so the modules' roles can be joined, and the
//!    joined machines can pull, while a module waits for one: decisions
//!    0013 and 0019); then each module that needs the core (OIDC clients, a
//!    database role or permissions) provisioned as `qd module add` does,
//!    then started (ruling R1 of 2026-11-29, decision 0012).
//! 5. **Verify**: every module's `hosts.yml` written from the core's
//!    machines, as the service's round does (a lake machine approved while
//!    a module waited for it is listed now; a module whose file changed is
//!    brought up again: decision 0013, amendment of 2026-11-30); government-data
//!    answers the version, every module is healthy, government-data is told
//!    the installed modules, and `install.json` is removed. A call that
//!    government-data does not answer (no connection, or a TLS handshake that
//!    fails) is tried again for up to [`ANSWER_WITHIN`]: Traefik may not
//!    have loaded the internal entry point's files the installer has just
//!    written, and serves another certificate until it does. An answer that
//!    is wrong (an HTTP error, another version) fails at once.
//!
//! The install is reported once it is done, and when it fails after a
//! version was chosen (decision 0004).
//!
//! A provision that waits for a lake machine longer than [`LAKE_WAIT`]
//! pauses ([`Done::WaitingForLake`], exit [`EXIT_WAITING_FOR_LAKE`]): a
//! person joins and approves that machine, which is a step of the install,
//! not a failure, so nothing is reported; run again, it resumes at
//! provision (manual install of 2026-12-15).
//!
//! It stops twice (decision 0006), each time for the installer to run a
//! module's own commands and run it again: after prepare, before anything
//! starts ([`Done::Prepared`]), and after the start while the internal
//! certificate is missing ([`Done::NeedsCertificate`]). No backup and no drain:
//! there is no data yet. It refuses an installation installed before
//! (`installed.json` without `install.json`); a failure leaves the modules
//! as they are and says the step it stopped at.

use std::path::{Path, PathBuf};
use std::time::Duration;

use updater::engine::{apply_order, CloudError, Offer, OfferedPackage};
use updater::state::Modules;

pub mod adapters;
mod progress;

pub use progress::{Progress, Step};

/// What `install` works through: the adapters that update an installation.
pub trait Installer {
    /// The verified index's version: `version`, or with none the newest
    /// not paused whose rollout reaches the installation; with the
    /// registry's credential to pull its images.
    fn choose(&self, version: Option<&str>) -> Result<Offer, CloudError>;
    /// One package of the offer, downloaded and checked by its SHA-256.
    fn download_package(&self, offer: &Offer, package: &OfferedPackage) -> Result<PathBuf, String>;
    /// Every image of the offer by digest, and the agent's helper image.
    fn pull_images(&self, offer: &Offer) -> Result<(), String>;
    fn put_package(&self, module: &str, package: &Path) -> Result<(), String>;
    /// Put the version (its `IMAGE_*` lines and `installed.json`), its
    /// modules starting in `order`.
    fn put_version(&self, version: &str, modules: &Modules, order: &[String])
        -> Result<(), String>;
    /// The modules that need nothing from the core started (provisioned
    /// first when they ask for secrets), in their order.
    fn start(&self) -> Result<(), String>;
    /// Each module that needs the core provisioned and started, in their
    /// order; run twice, it changes nothing.
    fn provision(&self) -> Result<(), CallError>;
    /// Whether the agent's certificate for the `internal` entry point
    /// exists.
    fn internal_certificate(&self) -> bool;
    /// government-data answers `version`, then every module's health.
    fn healthy(&self, version: &str) -> Result<(), CallError>;
    /// `PUT /updater/v1/modules`.
    fn tell_modules(&self) -> Result<(), CallError>;
    /// Before provisioning: `PUT /updater/v1/modules` as the service tells
    /// them (and the roles' secrets), so the modules' roles can be joined.
    /// A failure is logged, not fatal: verify tells the modules again.
    fn tell_modules_early(&self);
    /// The registry's token for the joined machines (decision 0013),
    /// handed once; a failure is logged, the service hands it again.
    fn hand_registry_token(&self);
    /// Every module's `hosts.yml` from the core's machines, each module whose
    /// file changed brought up again; a failure is logged, the service
    /// writes them again at each round.
    fn sync_module_hosts(&self);
    /// Wait `d` before a call is tried again.
    fn wait(&self, d: Duration);
    /// A report of kind `install`, or with `failed` (where it stopped and
    /// why) of kind `install_failed`; if it cannot be written, it does not
    /// matter.
    fn report(&self, version: &str, failed: Option<&str>);
}

/// Why a step that calls government-data's `updater/v1` failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// government-data did not answer: no connection, or its TLS handshake
    /// failed. Tried again for up to [`ANSWER_WITHIN`].
    NoAnswer(String),
    /// Anything else: an HTTP error answer, another version, a module not
    /// healthy. Not tried again.
    Failed(String),
}

/// How long the verify step tries again a call government-data does not
/// answer, [`ANSWER_EVERY`] apart, before it fails.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(60);
/// The wait between two tries of a call government-data did not answer.
pub const ANSWER_EVERY: Duration = Duration::from_secs(5);

/// How long the first index read is tried again while the release origin
/// refuses it (403), [`DENIED_EVERY`] apart: see [`choose`].
pub const DENIED_WITHIN: Duration = Duration::from_secs(120);
/// See [`DENIED_WITHIN`].
pub const DENIED_EVERY: Duration = Duration::from_secs(10);

/// How long `install` waits for a lake machine to be approved before it
/// pauses ([`Done::WaitingForLake`]).
pub const LAKE_WAIT: Duration = Duration::from_secs(60 * 60);
/// The agent's exit status when it paused for a lake machine.
pub const EXIT_WAITING_FOR_LAKE: u8 = 5;

/// How a run of `install` ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    /// Prepared, nothing started: run the module's first-start commands,
    /// then run it again.
    Prepared { version: String },
    /// Installed and answering.
    Installed { version: String },
    /// Started; the internal certificate is missing. Run it again once it
    /// is issued.
    NeedsCertificate { version: String },
    /// Provisioned up to a module that requires the lake, and no lake
    /// machine was approved within [`LAKE_WAIT`]. Run it again once one
    /// is: it resumes at provision.
    WaitingForLake { version: String },
}

/// The installation's files `install` looks at.
#[derive(Debug, Clone)]
pub struct Files {
    /// `updater/installed.json`.
    pub installed: PathBuf,
    /// `updater/install.json`.
    pub progress: PathBuf,
}

/// Install, or resume an install, up to where it can go now.
pub fn install(i: &dyn Installer, files: &Files, version: Option<&str>) -> Result<Done, String> {
    let (p, offer) = match Progress::load(&files.progress)? {
        Some(p) => {
            if let Some(v) = version.filter(|v| *v != p.version) {
                return Err(format!(
                    "an install of {} is in progress, not of {v}: run it again without --version",
                    p.version
                ));
            }
            (p, None)
        }
        None if files.installed.exists() => {
            return Err(format!(
                "{} exists: this installation was installed before; it is updated by \
                 the agent's service (`qd update` asks for one now), not installed again",
                files.installed.display()
            ));
        }
        None => {
            let o = choose(i, version).map_err(|e| stopped("choose", &cloud(e)))?;
            crate::progress!("platform {} chosen", o.version);
            let p = Progress::new(&o.version);
            p.save(&files.progress)?;
            (p, Some(o))
        }
    };
    let version = p.version.clone();
    let done = steps(i, files, p, offer);
    match &done {
        Ok(Done::Installed { .. }) => i.report(&version, None),
        Ok(Done::Prepared { .. } | Done::NeedsCertificate { .. } | Done::WaitingForLake { .. }) => {
        }
        Err(err) => i.report(&version, Some(err)),
    }
    done
}

/// The steps from the stored one, each stored before the next.
fn steps(
    i: &dyn Installer,
    files: &Files,
    mut p: Progress,
    mut offer: Option<Offer>,
) -> Result<Done, String> {
    loop {
        match p.step {
            Step::Prepare => {
                let o = match offer.take() {
                    Some(o) => o,
                    None => i
                        .choose(Some(&p.version))
                        .map_err(|e| stopped("prepare", &cloud(e)))?,
                };
                prepare(i, &o).map_err(|e| stopped("prepare", &e))?;
                p.step = Step::Prepared;
                p.save(&files.progress)?;
                return Ok(Done::Prepared { version: p.version });
            }
            Step::Prepared => p.step = Step::Start,
            Step::Start => {
                crate::progress!("starting the modules that need nothing from the core");
                i.start().map_err(|e| stopped("start", &e))?;
                p.step = Step::Provision;
            }
            Step::Provision => {
                if !i.internal_certificate() {
                    return Ok(Done::NeedsCertificate { version: p.version });
                }
                crate::progress!("provisioning the modules that need the core");
                i.tell_modules_early();
                i.hand_registry_token();
                match until_answered(i, &|| i.provision()) {
                    Ok(()) => {}
                    Err(e) if crate::modules::lake::waits_for_lake(&e) => {
                        return Ok(Done::WaitingForLake { version: p.version });
                    }
                    Err(e) => return Err(stopped("provision", &e)),
                }
                p.step = Step::Verify;
            }
            Step::Verify => {
                crate::progress!("checking that every module answers");
                i.sync_module_hosts();
                verify(i, &p.version).map_err(|e| stopped("verify", &e))?;
                Progress::remove(&files.progress)?;
                return Ok(Done::Installed { version: p.version });
            }
        }
        p.save(&files.progress)?;
    }
}

/// Everything fetched and checked before anything is put.
fn prepare(i: &dyn Installer, o: &Offer) -> Result<(), String> {
    let order = apply_order(&o.packages)?;
    let total = order.len();
    let downloaded = order
        .iter()
        .enumerate()
        .map(|(n, p)| {
            let package = i.download_package(o, p)?;
            crate::progress!(done = n + 1, total, "packages {}/{total}", n + 1);
            Ok((p.module.as_str(), package))
        })
        .collect::<Result<Vec<_>, String>>()?;
    i.pull_images(o)?;
    crate::progress!("putting platform {} in place", o.version);
    for (module, package) in &downloaded {
        i.put_package(module, package)?;
    }
    let order = crate::start_order::packages_core_first(&order);
    i.put_version(&o.version, &o.modules, &order)
}

fn verify(i: &dyn Installer, version: &str) -> Result<(), String> {
    until_answered(i, &|| i.healthy(version))?;
    until_answered(i, &|| i.tell_modules())
}

/// `call`, tried again while government-data does not answer it, for up to
/// [`ANSWER_WITHIN`]; any other failure at once.
fn until_answered(
    i: &dyn Installer,
    call: &dyn Fn() -> Result<(), CallError>,
) -> Result<(), String> {
    let mut waited = Duration::ZERO;
    loop {
        match call() {
            Ok(()) => return Ok(()),
            Err(CallError::NoAnswer(e)) if waited < ANSWER_WITHIN => {
                tracing::info!(
                    "no answer yet, trying again in {}s: {e}",
                    ANSWER_EVERY.as_secs()
                );
                i.wait(ANSWER_EVERY);
                waited += ANSWER_EVERY;
            }
            Err(CallError::NoAnswer(e) | CallError::Failed(e)) => return Err(e),
        }
    }
}

/// The first index read, tried again while the release origin refuses it
/// (HTTP 403) for up to [`DENIED_WITHIN`]: a server enrolled a moment ago
/// reads with a certificate the enrolment service has just let through its
/// download gate (a policy of the installation role), and AWS takes a few
/// seconds to apply a changed policy. A refusal that lasts is reported as
/// before, only later.
fn choose(i: &dyn Installer, version: Option<&str>) -> Result<Offer, CloudError> {
    let mut waited = Duration::ZERO;
    loop {
        match i.choose(version) {
            Err(CloudError::Rejected(m)) if m.contains(": 403") && waited < DENIED_WITHIN => {
                tracing::info!(
                    "the release origin refused the index, trying again in {}s \
                     (a new enrolment takes a moment to reach it): {m}",
                    DENIED_EVERY.as_secs()
                );
                i.wait(DENIED_EVERY);
                waited += DENIED_EVERY;
            }
            other => return other,
        }
    }
}

fn cloud(e: CloudError) -> String {
    match e {
        CloudError::Rejected(m) => format!("the cloud refused: {m}"),
        CloudError::Network(m) => format!("the cloud did not answer: {m}"),
    }
}

/// Where it stopped and why; the modules are left as they are.
fn stopped(step: &str, why: &str) -> String {
    format!("the install stopped at {step}: {why}; run it again to resume")
}

#[cfg(test)]
mod tests;
