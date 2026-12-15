//! `government-data-agent run`: the agent as a service (decision 0003 step
//! 11). It assembles the real host from the adapters, holds the agent's
//! lock, and runs the engine in rounds: each round loads the state file
//! (none: a new state at the installed version) and advances the engine
//! as the service until it has nothing to do now, then waits. The engine
//! asks the cloud every hour by itself, sooner on an "Update now".
//! Before each round the agent renews its certificate for the `internal`
//! entry point when less than 30 days are left ([`renewer`]).

use std::fs::File;
use std::path::Path;
use std::time::Duration;

use updater::engine::{advance, Host, Who};
use updater::state::State;

use crate::api::internal_files::InternalFiles;
use crate::api::renew::{Renewal, Renewer};
use crate::api::{tls, UpdaterApi};
use crate::aws::cloud::AwsCloud;
use crate::compose::DockerCompose;
use crate::config::Config;
use crate::host::{Adapters, AgentHost, SystemClock};
use crate::package_files::PackageFiles;
use crate::paths::Paths;
use crate::postgres::Postgres;

/// How long a round waits for the next when nothing is left to do.
pub const EVERY: Duration = Duration::from_secs(60);

/// The real host of the installation at `paths`, from its settings.
pub fn assemble(paths: &Paths) -> Result<AgentHost, String> {
    let config = Config::load(&paths.config_file())?;
    let api = config.api.as_ref().ok_or_else(|| {
        format!(
            "{}: run needs [api] url, government-data's updater/v1: without it no version \
             could be verified",
            paths.config_file().display()
        )
    })?;
    let adapters = Adapters {
        cloud: Box::new(AwsCloud::from_config(&config, paths)?),
        compose: Box::new(DockerCompose::new(paths)),
        database: Box::new(Postgres::new(paths, &config.helper_image())),
        packages: Box::new(PackageFiles::new(paths)),
        api: Box::new(UpdaterApi::from_settings(api, paths)?),
        provision: Box::new(crate::modules::provisioner::Provisioner::new(
            paths,
            Some(UpdaterApi::from_settings(api, paths)?),
            &config.helper_image(),
        )),
        clock: Box::new(SystemClock),
    };
    Ok(AgentHost::new(adapters, paths.state_file()).with_names(paths))
}

/// The renewal of the agent's certificate for the `internal` entry point,
/// through the API the settings name.
pub fn renewer(paths: &Paths) -> Result<Renewer, String> {
    let config = Config::load(&paths.config_file())?;
    let api = config
        .api
        .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
    let files = InternalFiles::new(paths);
    let transport = tls::Internal::new(files.clone(), api.connect)?;
    Ok(Renewer::new(&api.url, Box::new(transport), files))
}

/// The file `qd renew` writes to ask the running service to renew the
/// agent's certificate at its next round (the service holds the lock).
pub fn renew_request_file(paths: &Paths) -> std::path::PathBuf {
    paths.data_dir().join("updater/renew-requested")
}

/// Renew when due, or now when `qd renew` asked ([`renew_request_file`]),
/// and say what happened; a failure is tried again at the next round (the
/// certificate in use keeps working meanwhile).
pub fn renew_round(paths: &Paths, renewer: &Renewer, now: chrono::DateTime<chrono::Utc>) {
    let asked = renew_request_file(paths);
    if !asked.exists() {
        return renew(renewer, now);
    }
    match renewer.renew_now() {
        Ok(not_after) => {
            tracing::info!(%not_after, "the internal certificate was renewed, as qd renew asked");
            if let Err(e) = std::fs::remove_file(&asked) {
                tracing::warn!("{}: {e}", asked.display());
            }
        }
        Err(err) => tracing::warn!(
            "the internal certificate could not be renewed as qd renew asked, again at the next \
             round: {err}"
        ),
    }
}

/// Renew when due, and say what happened; a failure is tried again at the
/// next round (the certificate in use keeps working meanwhile).
pub fn renew(renewer: &Renewer, now: chrono::DateTime<chrono::Utc>) {
    match renewer.renew_if_due(now) {
        Ok(Renewal::NotDue { not_after }) => {
            tracing::debug!(%not_after, "the internal certificate is not due for renewal");
        }
        Ok(Renewal::Renewed { not_after }) => {
            tracing::info!(%not_after, "the internal certificate was renewed");
        }
        Err(err) => tracing::warn!("the internal certificate could not be renewed: {err}"),
    }
}

/// What hands the registry's token to government-data (decision 0013): the
/// origin's registry (ECR with the installation's credentials, or a
/// generic registry's, decision 0033), and `updater/v1`.
pub fn registry(paths: &Paths) -> Result<(crate::source::images::BoxedImages, UpdaterApi), String> {
    let config = Config::load(&paths.config_file())?;
    let settings = config
        .api
        .as_ref()
        .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
    let api = UpdaterApi::from_settings(settings, paths)?;
    Ok((AwsCloud::from_config(&config, paths)?.images, api))
}

/// Hand the registry's token when due, and say what happened (never the
/// token).
pub fn supply_registry(
    supply: &crate::registry::Supply,
    registry: &(crate::source::images::BoxedImages, UpdaterApi),
    now: chrono::DateTime<chrono::Utc>,
) {
    use crate::registry::Supplied;
    match supply.supply_if_due(now, &registry.0, &registry.1) {
        Supplied::NotDue => {}
        Supplied::Handed(expires_at) => {
            tracing::info!(%expires_at, "the registry's token was handed to the core");
        }
        Supplied::NotOffered => {
            tracing::debug!("government-data takes no registry token yet");
        }
        Supplied::Failed(err) => {
            tracing::warn!("the registry's token was not handed to the core: {err}");
        }
    }
}

/// Whether government-data lost the registry's token handed while it was
/// still valid (its API restarted outside an update, decision 0021): then
/// the token is due at once and the caller tells the modules anew, so their
/// roles' secrets, kept in memory too, are handed again.
pub fn registry_lost(
    supply: &crate::registry::Supply,
    registry: &(crate::source::images::BoxedImages, UpdaterApi),
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let lost = supply.lost(now, &registry.1);
    if lost {
        tracing::info!(
            "government-data holds no registry token (its API restarted): \
             the modules and the token are handed again"
        );
    }
    lost
}

/// The audit events the core has not taken yet, sent in order (decision
/// 0009): at start and before each round while any waits.
pub fn flush_audit(paths: &Paths) {
    let outbox = crate::api::modules::Outbox::new(paths);
    if !outbox.path.exists() {
        return;
    }
    let sent = Config::load(&paths.config_file()).and_then(|config| {
        let settings = config
            .api
            .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
        outbox.flush(&UpdaterApi::from_settings(&settings, paths)?)
    });
    match sent {
        Ok(0) => {}
        Ok(n) => tracing::info!(events = n, "waiting audit events sent"),
        Err(err) => tracing::warn!("the audit outbox could not be sent: {err}"),
    }
}

/// The clients of removed modules that government-data did not disable when
/// it was told (a `removing` progress file, decision 0009 point 8):
/// disabled now, before each round, until it answers.
pub fn disable_left_clients(paths: &Paths) {
    use crate::modules::Provision;
    let dir = paths.module_progress("x");
    let Some(dir) = dir.parent() else { return };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let modules: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.strip_suffix(".json").map(str::to_string)
        })
        .collect();
    if modules.is_empty() {
        return;
    }
    let api = Config::load(&paths.config_file())
        .ok()
        .and_then(|c| c.api)
        .and_then(|settings| UpdaterApi::from_settings(&settings, paths).ok());
    let p = crate::modules::provisioner::Provisioner::new(paths, api, "unused");
    for module in modules {
        let Ok(Some(progress)) = p.progress(&module) else {
            continue;
        };
        if progress.operation != "removing" {
            continue;
        }
        match p
            .disable_clients(&module)
            .and_then(|()| p.clear_progress(&module))
        {
            Ok(()) => tracing::info!(%module, "the removed module's clients were disabled"),
            Err(err) => tracing::debug!(%module, "its clients wait to be disabled: {err}"),
        }
    }
}

/// Every module's copy of the master's machine certificate brought up to
/// the core's (decision 0013, ruling C1): before each round, so a renewal
/// by the core's `node` reaches the modules within a round.
pub fn sync_machine_files(paths: &Paths) {
    let p = crate::modules::provisioner::Provisioner::new(paths, None, "unused");
    let source = match p.machine_source() {
        Ok(s) => s,
        Err(err) => {
            tracing::debug!("no machine certificate to copy: {err}");
            return;
        }
    };
    let (written, failed) = crate::machine_copies::MachineCopies::new(paths).sync(&source);
    for module in written {
        tracing::info!(%module, "the machine certificate was copied again");
    }
    for (module, err) in failed {
        tracing::warn!(%module, "its copy of the machine certificate is not up to date: {err}");
    }
}

/// The routes of modules served through a role machine's gate (decision
/// 0009, amendment of 2026-11-30), written again from the core's machines
/// before each round; nothing is asked when no installed module has one.
pub fn sync_gate_routes(paths: &Paths) {
    let compose = DockerCompose::new(paths);
    let api = std::cell::OnceCell::new();
    let gates = |module: &str| {
        let api = api.get_or_init(|| {
            Config::load(&paths.config_file()).and_then(|config| {
                let settings = config
                    .api
                    .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
                UpdaterApi::from_settings(&settings, paths)
            })
        });
        api.as_ref().map_err(Clone::clone)?.gates(module)
    };
    match compose.sync_gate_routes(&gates) {
        Ok(None) => {}
        Ok(Some(failed)) => {
            for (module, err) in failed {
                tracing::warn!(%module, "its route through the gate is not up to date: {err}");
            }
        }
        Err(err) => tracing::warn!("the routes through a gate were not looked at: {err}"),
    }
}

/// Each master module's `hosts.yml` written again from the core's machines
/// before each round (decision 0013, amendment of 2026-11-30), and the
/// names written into the running containers in place with the helper
/// image; nothing is asked of a core without `machine-hosts`.
pub fn sync_module_hosts(paths: &Paths) {
    let hosts = Config::load(&paths.config_file()).and_then(|config| {
        let helper = config.helper_image();
        let settings = config
            .api
            .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
        let api = UpdaterApi::from_settings(&settings, paths)?;
        let features = crate::host_ports::Api::features(&api)?;
        if !features.has(crate::installed_module::Features::MACHINE_HOSTS) {
            return Ok(None);
        }
        api.machines().map(|m| Some((m, helper)))
    });
    let (hosts, helper) = match hosts {
        Ok(Some(found)) => found,
        Ok(None) => return,
        Err(err) => {
            tracing::debug!("the other machines' names were not asked: {err}");
            return;
        }
    };
    crate::offsite::lake::follow(paths, &hosts);
    let mut compose = DockerCompose::new(paths);
    compose.helper = Some(helper);
    match compose.sync_hosts(&hosts) {
        Ok(failed) => {
            for (module, err) in failed {
                tracing::warn!(%module, "its hosts.yml is not up to date: {err}");
            }
        }
        Err(err) => tracing::warn!("the modules' hosts.yml were not looked at: {err}"),
    }
}

/// Settings → Mail of every module that asks for it written again from
/// the core's Settings → Mail before each round (core decision 0072,
/// amended 2026-12-08); nothing is asked of a core without `module-mail`,
/// nor when no installed module asks for it.
pub fn sync_mail(paths: &Paths) {
    let compose = DockerCompose::new(paths);
    let wanted = compose.order().is_ok_and(|modules| {
        modules.iter().any(|m| {
            crate::manifests::read(paths.install_dir(), m)
                .is_ok_and(|m| m.is_some_and(|m| m.wants(module_manifest::MAIL)))
        })
    });
    if !wanted {
        return;
    }
    let mail = Config::load(&paths.config_file()).and_then(|config| {
        let settings = config
            .api
            .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
        let api = UpdaterApi::from_settings(&settings, paths)?;
        let features = crate::host_ports::Api::features(&api)?;
        if !features.has(crate::installed_module::Features::MODULE_MAIL) {
            return Ok(None);
        }
        api.module_mail().map(Some)
    });
    let mail = match mail {
        Ok(Some(mail)) => mail,
        Ok(None) => return,
        Err(err) => {
            tracing::debug!("the mail settings were not asked: {err}");
            return;
        }
    };
    match compose.sync_mail(mail.as_ref()) {
        Ok(failed) => {
            for (module, err) in failed {
                tracing::warn!(%module, "its mail settings are not up to date: {err}");
            }
        }
        Err(err) => tracing::warn!("the modules' mail settings were not looked at: {err}"),
    }
}

/// The platform's time zone written again into every module that asks for
/// it (`settings: [timezone]`) before each round; nothing is asked of a
/// core without `module-timezone`, nor when no installed module asks.
pub fn sync_timezone(paths: &Paths) {
    let compose = DockerCompose::new(paths);
    let wanted = compose.order().is_ok_and(|modules| {
        modules.iter().any(|m| {
            crate::manifests::read(paths.install_dir(), m)
                .is_ok_and(|m| m.is_some_and(|m| m.wants(module_manifest::TIMEZONE)))
        })
    });
    if !wanted {
        return;
    }
    let timezone = Config::load(&paths.config_file()).and_then(|config| {
        let settings = config
            .api
            .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
        let api = UpdaterApi::from_settings(&settings, paths)?;
        let features = crate::host_ports::Api::features(&api)?;
        if !features.has(crate::installed_module::Features::MODULE_TIMEZONE) {
            return Ok(None);
        }
        api.platform_timezone().map(Some)
    });
    let timezone = match timezone {
        Ok(Some(tz)) => tz,
        Ok(None) => return,
        Err(err) => {
            tracing::debug!("the platform's time zone was not asked: {err}");
            return;
        }
    };
    match compose.sync_timezone(&timezone) {
        Ok(failed) => {
            for (module, err) in failed {
                tracing::warn!(%module, "its time zone is not up to date: {err}");
            }
        }
        Err(err) => tracing::warn!("the modules' time zone was not looked at: {err}"),
    }
}

/// The master's part of the lake's DRBD (core decision 0109) before each
/// round: the tool, the kit and the arguments its root unit runs
/// ([`crate::lake_tiebreaker`]); nothing from a core without it.
pub fn sync_lake_tiebreaker(paths: &Paths) {
    let answer = Config::load(&paths.config_file()).and_then(|config| {
        let settings = config
            .api
            .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
        let api = UpdaterApi::from_settings(&settings, paths)?;
        Ok(api.lake_drbd()?.map(|a| (a, api)))
    });
    let (answer, api) = match answer {
        Ok(Some(found)) => found,
        Ok(None) => return,
        Err(err) => {
            tracing::debug!("the lake's DRBD was not asked: {err}");
            return;
        }
    };
    let dir = std::path::Path::new(crate::lake_tiebreaker::DIR);
    match crate::lake_tiebreaker::look(&answer, &api, dir) {
        Ok(crate::lake_tiebreaker::Done::Written) => {
            tracing::info!("the master's part of the lake's DRBD was written: its unit applies it")
        }
        Ok(crate::lake_tiebreaker::Done::Nothing) => {}
        Err(err) => tracing::warn!("the master's part of the lake's DRBD: {err}"),
    }
}

/// The release origin's round (decision 0032): an announced move probed
/// and taken while no update is under way. `true` when it switched: the
/// service stops for its unit to start it on the new origin. After a
/// switch or a failure the state goes to the core again, with the origin.
pub fn origin_round(paths: &Paths) -> bool {
    use crate::origin::{probe::OriginProber, round, Given, Round};
    let prober = OriginProber {
        paths: paths.clone(),
        given: Given::default(),
    };
    let done = round(paths, &prober, chrono::Utc::now());
    let tell = || {
        let sent = Config::load(&paths.config_file()).and_then(|config| {
            let settings = config
                .api
                .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
            let api = UpdaterApi::from_settings(&settings, paths)?;
            match State::load(&paths.state_file())? {
                Some(state) => crate::host_ports::Api::put_state(&api, &state),
                None => Ok(()),
            }
        });
        if let Err(e) = sent {
            tracing::debug!("the origin was not told to the core: {e}");
        }
    };
    match done {
        Round::Nothing => false,
        Round::Waits => {
            tracing::debug!("the release origin's move waits for the update to end");
            false
        }
        Round::Failed(_) => {
            tell();
            false
        }
        Round::Switched(_) => {
            tell();
            true
        }
    }
}

/// The agent's lock, held while it lives: one agent per installation.
pub fn lock(paths: &Paths) -> Result<File, String> {
    let path = paths.data_dir().join("updater/agent.lock");
    let what = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(what)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(what)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "another agent runs on this installation ({} is locked)",
            path.display()
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(what(e)),
    }
}

/// One round: the state file (or a new state at the installed version),
/// then the engine until it has nothing to do now.
pub fn round(host: &dyn Host, state_file: &Path) -> Result<(), String> {
    let mut state = match State::load(state_file)? {
        Some(s) => s,
        None => {
            let installed = host.installed()?;
            tracing::info!(version = %installed.version, "a new state at the installed version");
            let s = State::new(&installed.version);
            host.save(&s)?;
            s
        }
    };
    // An entity's configuration release being applied holds the engine at
    // idle (decision 0024, point 6); one waiting for approval does not.
    if matches!(state.phase, updater::state::Phase::Idle) && configuration_holds(state_file) {
        tracing::info!("a configuration release is being applied: the engine waits");
        return Ok(());
    }
    advance(host, &mut state, Who::Service)
}

/// Whether a configuration release holds the engine: its state file beside
/// the engine's (`/var/lib/government-data/configuration/state.json`).
fn configuration_holds(state_file: &Path) -> bool {
    let Some(data) = state_file.parent().and_then(Path::parent) else {
        return false;
    };
    let file = data.join("configuration/state.json");
    crate::configuration::state::ConfigState::load(&file).is_ok_and(|s| s.holds_engine())
}

/// The service's round of an entity's configuration release (decision
/// 0024): an open one taken on (an approval read, the dashboards
/// imported); a failure is logged and tried again at the next round.
pub fn configuration_round(paths: &Paths) {
    let state = crate::configuration::state::ConfigState::load(
        &crate::configuration::files::ConfigFiles::new(paths).state_file(),
    );
    if !state.is_ok_and(|s| s.current.is_some_and(|c| c.phase.open())) {
        return;
    }
    let done = crate::update::client(paths).and_then(|api| {
        crate::configuration::files::with_api(paths, &api, |host| {
            crate::configuration::round(host).map(|_| ())
        })
    });
    if let Err(err) = done {
        tracing::warn!("the configuration release's round: {err}");
    }
}

/// Rounds, `every` apart, `rounds` of them (`None`: for as long as it
/// lives). A round that fails is logged; the next one runs.
pub fn run(host: &dyn Host, state_file: &Path, every: Duration, rounds: Option<u64>) {
    run_with(host, state_file, every, rounds, &mut || ());
}

/// [`run`], doing `before` ahead of each round (the certificate's renewal);
/// `true` when it stopped for its service to start the release's agent it
/// put in its place.
pub fn run_with(
    host: &dyn Host,
    state_file: &Path,
    every: Duration,
    rounds: Option<u64>,
    before: &mut dyn FnMut(),
) -> bool {
    run_until(host, state_file, every, rounds, &mut || {
        before();
        false
    })
}

/// [`run_with`], where `before` may stop the service for its unit to start
/// it again (`true`): the release origin switched (decision 0032), and the
/// adapters must be made anew from the new agent.toml.
pub fn run_until(
    host: &dyn Host,
    state_file: &Path,
    every: Duration,
    rounds: Option<u64>,
    before: &mut dyn FnMut() -> bool,
) -> bool {
    let mut done = 0;
    loop {
        if before() {
            return true;
        }
        if let Err(err) = round(host, state_file) {
            tracing::error!("the round failed: {err}");
        }
        // It put the release's agent in its place (gap 6): it stops, and
        // its service starts the new binary.
        if host.restart_requested() {
            return true;
        }
        done += 1;
        if rounds.is_some_and(|n| done >= n) {
            return false;
        }
        host.wait(every);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_agent_holds_the_lock() {
        let r = std::env::temp_dir().join(format!("agent-lock-{}", std::process::id()));
        let paths = Paths::under(&r);
        let held = lock(&paths).unwrap();
        assert!(lock(&paths).unwrap_err().contains("another agent runs"));
        drop(held);
        lock(&paths).unwrap();
        std::fs::remove_dir_all(r).unwrap();
    }

    #[test]
    fn run_needs_the_api() {
        let r = std::env::temp_dir().join(format!("agent-assemble-{}", std::process::id()));
        let paths = Paths::under(&r);
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let text = "installation = \"inst-0001\"\nchannel = \"stable\"\n[aws]\n\
            region = \"us-east-1\"\nbucket = \"releases\"\n\
            trust_anchor_arn = \"arn:aws:rolesanywhere:us-east-1:1:trust-anchor/a\"\n\
            profile_arn = \"arn:aws:rolesanywhere:us-east-1:1:profile/p\"\n\
            role_arn = \"arn:aws:iam::1:role/r\"\n";
        std::fs::write(paths.config_file(), text).unwrap();
        assert!(assemble(&paths).unwrap_err().contains("run needs [api]"));
        std::fs::remove_dir_all(r).unwrap();
    }
}
