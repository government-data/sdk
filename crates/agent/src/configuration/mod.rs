//! An entity's configuration release applied by the agent (decision 0024,
//! point 6): a small state machine beside the update engine, behind
//! [`ConfigHost`] (the core, the files, the module that imports the
//! dashboards), its state written before each step that changes something,
//! every step safe to run twice.
//!
//! | Phase | What |
//! | --- | --- |
//! | `received` | the archive kept, its checksum and origin verified |
//! | `submitted` | `PUT /updater/v1/configuration/{version}`: a draft, or `main` on an empty catalog |
//! | `approved` | waits for the core: a steward approves the draft |
//! | `dashboards` | the module providing `dashboards` imports them |
//! | `done` | the core told what was imported |
//! | `staged` | loaded in stages from Settings (core decision 0114): the dashboards imported whenever a stage asks |
//!
//! An apply is refused while the update engine is not idle; the engine
//! waits while a release is `received`, `submitted` or `dashboards`, not
//! while it waits for a steward. The agent never fetches a release by
//! itself and sends no configuration to AWS.

use semver::Version;

use config_model::{sha256_hex, sums, Expected, Release};

use crate::api::configuration::{Answer, DatasetBody, Overview, RulesFile, Submission};

pub mod archive;
pub mod cli;
pub mod decide;
pub mod files;
pub mod orders;
pub mod seed;
pub mod seed_link;
pub mod state;

use state::{ConfigPhase, ConfigState, Current, Dashboards};

/// What the configuration's steps need.
pub trait ConfigHost {
    /// Whether the update engine is idle.
    fn engine_idle(&self) -> Result<bool, String>;
    /// The platform version installed.
    fn installed_platform(&self) -> Result<Version, String>;
    /// The repository this installation takes (`qd config init`).
    fn repository(&self) -> Result<Option<String>, String>;
    fn load(&self) -> Result<ConfigState, String>;
    fn save(&self, state: &ConfigState) -> Result<(), String>;
    /// Keeps the archive and unpacks it; again, it changes nothing.
    fn keep(&self, version: &str, sha256: &str, bytes: &[u8]) -> Result<(), String>;
    /// The kept archive's bytes.
    fn kept(&self, version: &str, sha256: &str) -> Result<Vec<u8>, String>;
    fn submit(&self, submission: &Submission) -> Result<Answer, String>;
    fn overview(&self) -> Result<Overview, String>;
    /// Exports what it will overwrite, then imports the release's
    /// dashboards with the module that provides them.
    fn import_dashboards(&self, version: &str) -> Result<Dashboards, String>;
    fn report_dashboards(
        &self,
        version: &str,
        sha256: &str,
        dashboards: &Dashboards,
    ) -> Result<(), String>;
}

/// `qd config apply`'s request.
#[derive(Debug, Clone)]
pub struct Apply<'a> {
    pub bytes: &'a [u8],
    /// The SHA-256 given (`--sha256`, or the archive's `SHA256SUMS` line).
    pub sha256: &'a str,
    pub operator: &'a str,
    pub dry_run: bool,
    /// Kept whole to be loaded in stages from Settings (core decision
    /// 0114): nothing written until a person loads a stage.
    pub staged: bool,
}

/// What an apply ended in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// A dry run: what the core would do.
    Checked(Box<Answer>),
    /// The release where it stopped (waiting, done, refused, …).
    Phase(Box<Current>),
}

/// The release's identity as `qd` prints it before asking.
pub fn describe(bytes: &[u8], host: &dyn ConfigHost) -> Result<Release, String> {
    verify(bytes, host)
}

/// Applies a release: verified, kept, sent to the core, and as far as it
/// goes now (a draft waits for its approval; the service's rounds go on).
pub fn apply(host: &dyn ConfigHost, request: &Apply<'_>) -> Result<Applied, String> {
    if !host.engine_idle()? {
        return Err(
            "a platform update is in progress; apply again when `qd status` says idle".into(),
        );
    }
    let got = sha256_hex(request.bytes);
    sums::check(request.sha256, &got).map_err(|e| e.to_string())?;
    let release = verify(request.bytes, host)?;
    let m = &release.manifest;
    let version = m.version.to_string();
    let mut state = host.load()?;
    match state.received.get(&version) {
        Some(sha) if *sha != got => {
            return Err(format!(
                "release {version} was received with SHA-256 {sha}; these bytes are {got}: \
                 a release is never replaced, a fix is a new version"
            ))
        }
        Some(_) if !request.dry_run => {
            if let Some(c) = state.current.as_ref().filter(|c| c.version == version) {
                // The same bytes again: where it is, or on from there.
                return if c.phase.open() {
                    advance(host).map(|c| Applied::Phase(Box::new(c)))
                } else {
                    Ok(Applied::Phase(Box::new(c.clone())))
                };
            }
        }
        _ => {}
    }
    if let Some(c) = state.current.as_ref() {
        if c.phase.holds_engine() && c.version != version {
            return Err(format!(
                "release {} is being applied ({}); it goes on at the agent's next round",
                c.version,
                c.phase.name()
            ));
        }
    }
    let mut submission = submission(&release, &got, request.operator)?;
    submission.staged = request.staged;
    if request.dry_run {
        submission.dry_run = true;
        return host
            .submit(&submission)
            .map(|a| Applied::Checked(Box::new(a)));
    }
    host.keep(&version, &got, request.bytes)?;
    state.received.insert(version.clone(), got.clone());
    // A release waiting for approval is superseded: the core marks its
    // draft so when it takes this one.
    state.current = Some(Current {
        version,
        sha256: got,
        repository: m.repository.clone(),
        source_tag: m.source_tag.clone(),
        source_commit: m.source_commit.clone(),
        operator: request.operator.to_string(),
        phase: ConfigPhase::Received,
        detail: String::new(),
        main_commit: None,
        dashboards: None,
        reported: false,
        staged: request.staged,
        dashboards_request: None,
    });
    host.save(&state)?;
    advance(host).map(|c| Applied::Phase(Box::new(c)))
}

/// The release's checks against the installation.
fn verify(bytes: &[u8], host: &dyn ConfigHost) -> Result<Release, String> {
    let repository = host
        .repository()?
        .ok_or("no repository configured: run `qd config init OWNER/REPO` first")?;
    let expected = Expected {
        repository: Some(repository),
        platform: Some(host.installed_platform()?),
    };
    let members = archive::members(bytes)?;
    Release::verify(members, &expected).map_err(|e| e.to_string())
}

/// The core's body for `release`.
fn submission(release: &Release, sha256: &str, operator: &str) -> Result<Submission, String> {
    let m = &release.manifest;
    let datasets = release
        .catalog()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|d| DatasetBody {
            dataset: d.dataset,
            mapping: d.mapping,
            rules: d
                .rules
                .into_iter()
                .map(|(file, yaml)| RulesFile { file, yaml })
                .collect(),
        })
        .collect();
    Ok(Submission {
        version: m.version.to_string(),
        source_tag: m.source_tag.clone(),
        source_commit: m.source_commit.clone(),
        repository: m.repository.clone(),
        sha256: sha256.to_string(),
        operator: operator.to_string(),
        dry_run: false,
        datasets,
        sources: named(release.sources()),
        campaigns: named(release.campaigns()),
        schedules: named(release.schedules()),
        documents: release
            .form_documents()
            .into_iter()
            .map(|(path, yaml)| crate::api::configuration::DocumentBody { path, yaml })
            .collect(),
        layouts: release
            .layouts()
            .into_iter()
            .map(
                |(source, series, yaml)| crate::api::configuration::LayoutsBody {
                    source,
                    series,
                    yaml,
                },
            )
            .collect(),
        staged: false,
        seed: release
            .seed_steps()
            .into_iter()
            .map(|s| crate::api::configuration::SeedStepBody {
                step: s.step,
                description: s.description,
            })
            .collect(),
        dashboards: u32::try_from(release.dashboards().len()).unwrap_or(u32::MAX),
    })
}

fn named(files: Vec<(String, String)>) -> Vec<crate::api::configuration::SourceBody> {
    files
        .into_iter()
        .map(|(name, yaml)| crate::api::configuration::SourceBody { name, yaml })
        .collect()
}

/// Takes the current release as far as it goes now; where it stopped.
pub fn advance(host: &dyn ConfigHost) -> Result<Current, String> {
    let mut state = host.load()?;
    let mut c = state.current.clone().ok_or("no configuration release")?;
    loop {
        match c.phase {
            ConfigPhase::Received => {
                let bytes = host.kept(&c.version, &c.sha256)?;
                let release = verify(&bytes, host)?;
                let mut body = submission(&release, &c.sha256, &c.operator)?;
                body.staged = c.staged;
                let answer = host.submit(&body)?;
                c.phase = ConfigPhase::Submitted;
                follow(&mut c, &answer.state, answer.main_commit, answer.reason);
            }
            ConfigPhase::Submitted | ConfigPhase::Approved => {
                let overview = host.overview()?;
                let listed = overview
                    .releases
                    .into_iter()
                    .find(|r| r.version == c.version && r.sha256 == c.sha256);
                let Some(l) = listed else {
                    return Err(format!("the core does not know release {}", c.version));
                };
                let before = c.phase;
                follow(&mut c, &l.state, l.main_commit, l.reason);
                if c.phase == before {
                    save(host, &mut state, &c)?;
                    return Ok(c);
                }
            }
            ConfigPhase::Staged => {
                staged(host, &mut c)?;
                save(host, &mut state, &c)?;
                return Ok(c);
            }
            ConfigPhase::Dashboards if c.dashboards.is_none() => {
                c.dashboards = Some(host.import_dashboards(&c.version)?);
            }
            ConfigPhase::Dashboards => {
                let d = c.dashboards.clone().unwrap_or(Dashboards::Skipped);
                host.report_dashboards(&c.version, &c.sha256, &d)?;
                c.reported = true;
                c.phase = ConfigPhase::Done;
            }
            _ => {
                save(host, &mut state, &c)?;
                return Ok(c);
            }
        }
        save(host, &mut state, &c)?;
    }
}

/// The phase the core's `state` means.
fn follow(c: &mut Current, state: &str, main: Option<String>, reason: Option<String>) {
    c.phase = match state {
        "applied" => {
            c.main_commit = main;
            ConfigPhase::Dashboards
        }
        "pending_approval" => ConfigPhase::Approved,
        "refused" => ConfigPhase::Refused,
        "superseded" => ConfigPhase::Superseded,
        "discarded" => ConfigPhase::Discarded,
        "staged" => ConfigPhase::Staged,
        _ => c.phase,
    };
    if let Some(reason) = reason {
        c.detail = reason;
    }
}

/// A staged release's round: the dashboards imported (and the core told)
/// when a stage asked since the last import; superseded or discarded
/// ends it. It stays `staged` once every item is loaded (`applied` at the
/// core): a stage undone may ask again.
fn staged(host: &dyn ConfigHost, c: &mut Current) -> Result<(), String> {
    let listed = host
        .overview()?
        .releases
        .into_iter()
        .find(|r| r.version == c.version && r.sha256 == c.sha256)
        .ok_or_else(|| format!("the core does not know release {}", c.version))?;
    if listed.dashboards_requested_at.is_some()
        && listed.dashboards_requested_at != c.dashboards_request
    {
        let d = host.import_dashboards(&c.version)?;
        host.report_dashboards(&c.version, &c.sha256, &d)?;
        c.dashboards = Some(d);
        c.reported = true;
        c.dashboards_request = listed.dashboards_requested_at;
    }
    match listed.state.as_str() {
        "applied" => c.main_commit = listed.main_commit.or(c.main_commit.take()),
        "superseded" => c.phase = ConfigPhase::Superseded,
        "discarded" => c.phase = ConfigPhase::Discarded,
        _ => {}
    }
    Ok(())
}

fn save(host: &dyn ConfigHost, state: &mut ConfigState, c: &Current) -> Result<(), String> {
    state.current = Some(c.clone());
    host.save(state)
}

/// The service's round: an open release taken on; nothing without one.
pub fn round(host: &dyn ConfigHost) -> Result<Option<Current>, String> {
    let state = host.load()?;
    match state.current {
        Some(c) if c.phase.open() => advance(host).map(Some),
        _ => Ok(None),
    }
}

/// For `qd module add`: when the added module imports a release's
/// dashboards and the last release applied had them imported into it, a
/// module added again (after a purge, its database new) holds none of them.
/// They are imported again from the release kept here (applying the same
/// release again does not: a release is done once), the core told, the
/// state updated. The line that says what happened; none when nothing was
/// to do.
pub fn dashboards_after_add(
    host: &dyn ConfigHost,
    manifest: Option<&module_manifest::Manifest>,
) -> Option<String> {
    let m = manifest?;
    if m.configuration.as_ref()?.consumes != "dashboards" {
        return None;
    }
    let mut state = host.load().ok()?;
    let mut c = state.current.clone()?;
    match (&c.phase, &c.dashboards) {
        (
            state::ConfigPhase::Done | state::ConfigPhase::Staged,
            Some(state::Dashboards::Imported { module, .. }),
        ) if *module == m.name => {}
        _ => return None,
    }
    let again = host
        .import_dashboards(&c.version)
        .and_then(|d| {
            host.report_dashboards(&c.version, &c.sha256, &d)?;
            Ok(d)
        })
        .and_then(|d| {
            c.dashboards = Some(d.clone());
            state.current = Some(c.clone());
            host.save(&state)?;
            Ok(d)
        });
    Some(match again {
        Ok(state::Dashboards::Imported { uuids, .. }) => format!(
            "configuration release {}'s dashboards imported again into {} ({} objects)",
            c.version,
            m.name,
            uuids.len()
        ),
        Ok(_) => format!(
            "configuration release {} has no dashboards for {} any more",
            c.version, m.name
        ),
        Err(e) => format!(
            "{} holds none of configuration release {}'s dashboards: importing them again \
             failed ({e}); qd module add {} again tries again",
            m.name, c.version, m.name
        ),
    })
}

/// [`dashboards_after_add`] with the real host (government-data's API); a
/// warning when it cannot be built.
pub fn dashboards_after_add_here(
    paths: &crate::paths::Paths,
    manifest: Option<&module_manifest::Manifest>,
) -> Option<String> {
    let m = manifest?;
    m.configuration
        .as_ref()
        .filter(|c| c.consumes == "dashboards")?;
    let api = match crate::update::client(paths) {
        Ok(api) => api,
        Err(e) => {
            return Some(format!(
                "the configuration's dashboards were not looked at: {e}"
            ))
        }
    };
    files::with_api(paths, &api, |host| Ok(dashboards_after_add(host, Some(m)))).unwrap_or_else(
        |e| {
            Some(format!(
                "the configuration's dashboards were not looked at: {e}"
            ))
        },
    )
}

#[cfg(test)]
mod cli_tests;
#[cfg(test)]
mod tests;
