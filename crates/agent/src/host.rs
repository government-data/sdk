//! The real [`Host`] of the update engine, composed of one adapter per
//! concern (decision 0003), each behind its own trait so it is tested on its
//! own and the composition is tested with fakes:
//!
//! | Adapter | `Host` methods |
//! | --- | --- |
//! | [`Cloud`] (AWS) | `check_cloud`, `report_to_cloud`, `report_replica_refused`, `download_package`, `pull_images` |
//! | [`Compose`] (Docker Compose) | `put_version`, `start`, `installed`, the module health of `healthy` |
//! | [`Database`] (PostgreSQL) | `back_up`, `restore_database` |
//! | [`Packages`] (package files) | `free_space`, `save_package`, `manifest`, `put_package`, `install_commands` |
//! | [`Api`] (government-data's `updater/v1`) | telling `save`, `orders`, `maintenance`, `drain`, the version of `healthy`, `replicas` (with [`Compose`]'s manifests) |
//! | [`crate::modules::Provision`] (secrets, PostgreSQL, `updater/v1`) | `provision` (decision 0009) |
//!
//! The host also tells government-data which modules are installed
//! ([`AgentHost::tell_modules`]) after every version it starts and when the
//! agent starts, so the core knows them (decision 0003).
//!
//! `now`, `wait` and writing the state file are the agent's own.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};

use module_manifest::Manifest;
use updater::engine::{
    CloudError, Drain, Host, Installed, Offer, OfferedPackage, Replica, RoleBackup,
};
use updater::policy::Orders;
use updater::state::{ModulePackage, Modules, Outcome, State};

pub use crate::installed_module::{Features, InLanguages, InstalledModule, ModuleMenu};

pub use crate::host_ports::{Api, Clock, Cloud, Compose, Database, Packages, SystemClock};

/// Every adapter the host is made of.
pub struct Adapters {
    pub cloud: Box<dyn Cloud>,
    pub compose: Box<dyn Compose>,
    pub database: Box<dyn Database>,
    pub packages: Box<dyn Packages>,
    pub api: Box<dyn Api>,
    /// What a module's package asks for (decision 0009).
    pub provision: Box<dyn crate::modules::Provision>,
    pub clock: Box<dyn Clock>,
}

impl std::fmt::Debug for Adapters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Adapters").finish_non_exhaustive()
    }
}

/// The engine's host: the adapters, and the state file it writes.
#[derive(Debug)]
pub struct AgentHost {
    adapters: Adapters,
    state_file: PathBuf,
    /// The modules whose packages were put since the last version was put,
    /// in that order: the engine puts them a module after those it
    /// requires.
    put_order: RefCell<Vec<String>>,
    /// government-data has not been told the installed modules since the agent
    /// started or a version was put.
    modules_untold: Cell<bool>,
    /// government-data was told the installed modules since
    /// [`AgentHost::take_told`] last asked.
    told_anew: Cell<bool>,
    /// The clusters' registry token and where it is handed (the service
    /// only): kept here so that waiting for the joined machines hands it
    /// to a core the start restarted, not only the next round.
    registry: Option<KeptRegistry>,
    /// The joined machines' failing containers' lines, as their reports
    /// said them, until the engine takes them.
    machine_logs: RefCell<Vec<String>>,
    /// The running agent, which replaces itself with the release's (the
    /// service only, gap 6); none: it keeps itself.
    self_update: Option<crate::self_update::SelfUpdate>,
    /// It put the release's agent in its place: the service stops.
    restart: Cell<bool>,
    /// Where the modules' names of the other machines are written from
    /// the core's (the service and `qd restore`); none: not written.
    names: Option<crate::paths::Paths>,
}

/// The registry's token: when it is due, where it comes from and goes.
pub struct KeptRegistry {
    pub supply: crate::registry::Supply,
    pub pair: (crate::source::images::BoxedImages, crate::api::UpdaterApi),
}

impl std::fmt::Debug for KeptRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeptRegistry").finish_non_exhaustive()
    }
}

impl AgentHost {
    pub fn new(adapters: Adapters, state_file: PathBuf) -> Self {
        Self {
            adapters,
            state_file,
            put_order: RefCell::default(),
            modules_untold: Cell::new(true),
            told_anew: Cell::new(false),
            registry: None,
            machine_logs: RefCell::default(),
            self_update: None,
            restart: Cell::new(false),
            names: None,
        }
    }

    /// The service's host: it replaces itself with the release's agent.
    pub fn with_self_update(mut self, me: crate::self_update::SelfUpdate) -> Self {
        self.self_update = Some(me);
        self
    }

    /// The service's host: it keeps the registry's token handed.
    /// The modules' names of the other machines written again from the
    /// core's when the lake moves to its copy (a restore).
    #[must_use]
    pub fn with_names(mut self, paths: &crate::paths::Paths) -> Self {
        self.names = Some(paths.clone());
        self
    }
    pub fn with_registry(
        mut self,
        pair: (crate::source::images::BoxedImages, crate::api::UpdaterApi),
    ) -> Self {
        self.registry = Some(KeptRegistry {
            supply: crate::registry::Supply::default(),
            pair,
        });
        self
    }

    /// Tell government-data the installed modules until it has heard them, and
    /// hand the registry's token when due: at once after it was told the
    /// modules anew (decision 0013), and when it lost the one handed (its
    /// API restarted: then the modules are told again too, decision 0021).
    pub fn keep_told(&self, now: DateTime<Utc>) {
        let Some(r) = &self.registry else {
            self.tell_modules_if_untold();
            return;
        };
        if crate::service::registry_lost(&r.supply, &r.pair, now) {
            self.tell_again();
        }
        self.tell_modules_if_untold();
        if self.take_told() {
            r.supply.again_now();
        }
        crate::service::supply_registry(&r.supply, &r.pair, now);
    }

    /// Tell government-data every installed module (`PUT /updater/v1/modules`,
    /// the whole list, so telling it twice changes nothing). A failure is
    /// logged and told again by [`AgentHost::tell_modules_if_untold`].
    pub fn tell_modules(&self) {
        match self.put_modules() {
            Ok(()) => {
                self.modules_untold.set(false);
                self.told_anew.set(true);
            }
            Err(err) => {
                self.modules_untold.set(true);
                tracing::warn!("government-data was not told the installed modules: {err}");
            }
        }
    }

    /// `PUT /updater/v1/modules` with every installed module, saying why
    /// when it fails.
    pub fn put_modules(&self) -> Result<(), String> {
        let compose = &self.adapters.compose;
        // Its features unknown (its API just started and did not answer
        // `/version` yet): not told, so the next round tells it again. Told
        // with no features, the roles' secrets were never handed and the
        // core, which keeps them in memory, gave the machines none: qd-node
        // then removed the module's `secrets/` and could not start it.
        let features = self
            .adapters
            .api
            .features()
            .map_err(|err| format!("government-data's features are not known: {err}"))?;
        let i = compose.installed()?;
        let mut manifests = Vec::new();
        let modules = i
            .modules
            .iter()
            .map(|(name, m)| {
                let manifest = compose.manifest(name)?;
                let mut told = InstalledModule::new(name, &m.version, manifest.as_ref(), &features);
                if let Some(manifest) = manifest {
                    told.roles = compose.roles(name, &manifest);
                    told.events = compose.events(name, &manifest);
                    if let Some(menu) = told.menu.as_mut() {
                        menu.icon = compose.menu_icon(name, &manifest);
                    }
                    manifests.push(manifest);
                }
                Ok(told)
            })
            .collect::<Result<Vec<_>, String>>()?;
        self.adapters.api.put_modules(&modules)?;
        if features.has(Features::ROLE_SECRETS) {
            self.hand_role_secrets(&modules, &manifests)?;
        }
        Ok(())
    }

    /// Each module's roles' declared secrets to the core, after the list
    /// that names its roles (decision 0013, ruling 44).
    fn hand_role_secrets(
        &self,
        modules: &[InstalledModule],
        manifests: &[Manifest],
    ) -> Result<(), String> {
        let provision = &self.adapters.provision;
        // The first install runs: a module not provisioned yet has no
        // secret files yet.
        let installing = self
            .names
            .as_ref()
            .is_some_and(|p| p.install_progress().exists());
        for manifest in manifests {
            let Some(told) = modules.iter().find(|m| m.name == manifest.name) else {
                continue;
            };
            let read = |owner: &str, name: &str| provision.secret(owner, name);
            if let Some(body) = crate::role_secrets::handed(
                &manifest.name,
                manifest,
                &told.roles,
                manifests,
                &read,
                installing,
            ) {
                self.adapters.api.put_role_secrets(&manifest.name, &body)?;
            }
        }
        Ok(())
    }

    /// [`AgentHost::tell_modules`] when government-data has not been told them
    /// since the agent started or the last version was put (or telling it
    /// failed): the service does it before each round.
    /// `qd doctor`'s checks of the core and the modules: the core answers
    /// the installed version, and every module is healthy.
    pub fn doctor(&self) -> Vec<crate::doctor::Finding> {
        use crate::doctor::{Finding, Outcome};
        let one = |check, outcome, detail: String| Finding {
            check,
            outcome,
            detail,
        };
        let mut out = Vec::new();
        // The core answers its own module's version, which a platform
        // version that changes only other modules leaves as it was: the
        // same expectation as the engine's after applying.
        let installed = self.adapters.compose.installed().ok().map(|i| {
            let core = updater::state::core_version(&i.version, &i.modules).to_string();
            (core, i.version)
        });
        match (self.adapters.api.version(), installed) {
            (Ok(v), Some((core, platform))) if v == core => {
                let detail = if core == platform {
                    format!("answers {v}, the installed version")
                } else {
                    format!("answers {v}, its module's version in the installed {platform}")
                };
                out.push(one("core", Outcome::Pass, detail));
            }
            (Ok(v), Some((core, platform))) => out.push(one(
                "core",
                Outcome::Fail,
                format!(
                    "answers {v}, not {core} (its module's version in the installed {platform}): \
                     qd update, or install.sh again to resume"
                ),
            )),
            (Ok(v), None) => out.push(one(
                "core",
                Outcome::Warn,
                format!("answers {v}; nothing installed yet"),
            )),
            (Err(e), _) => out.push(one(
                "core",
                Outcome::Fail,
                format!("does not answer: {e} (docker compose -p government-data ps, its logs)"),
            )),
        }
        match self.adapters.compose.modules_healthy() {
            Ok(()) => out.push(one("modules", Outcome::Pass, "every module healthy".into())),
            Err(e) => out.push(one(
                "modules",
                Outcome::Fail,
                format!(
                    "{e} (docker compose -p <module> logs; a machine role's: Settings → Machines)"
                ),
            )),
        }
        // Each joined machine's clock against the master's (2026-12-24).
        if let Ok(clocks) = self.adapters.api.machine_clocks() {
            out.push(crate::machine_clock::doctor(
                &clocks,
                crate::machine_clock::master_synchronized(),
            ));
        }
        if let Ok(disks) = self.adapters.api.lake_disks() {
            let threshold = std::env::var(crate::lake_room::FULL_PERCENT_VAR).ok();
            let full = crate::lake_room::full_percent(threshold.as_deref());
            let point = self
                .adapters
                .api
                .lake_point()
                .unwrap_or(updater::engine::LakePoint::None);
            out.extend(crate::lake_room::doctor(&disks, full, &point));
            if let Ok(pools) = self.adapters.api.lake_pools() {
                out.extend(pools.doctor(&disks, full));
            }
        }
        out
    }

    pub fn tell_modules_if_untold(&self) {
        if self.modules_untold.get() {
            self.tell_modules();
        }
    }

    /// Tell government-data the installed modules again at the next
    /// [`AgentHost::tell_modules_if_untold`]: its API restarted and forgot
    /// what it keeps in memory (decision 0021).
    pub fn tell_again(&self) {
        self.modules_untold.set(true);
    }

    /// Whether government-data was told the installed modules since the last
    /// call (at start, or after a version was put: its API may have
    /// restarted and forgotten what it keeps in memory).
    pub fn take_told(&self) -> bool {
        self.told_anew.replace(false)
    }
}

impl Host for AgentHost {
    fn now(&self) -> DateTime<Utc> {
        self.adapters.clock.now()
    }
    fn wait(&self, d: Duration) {
        self.adapters.clock.wait(d);
    }
    /// The state file first, then the API; the API may be updating, so its
    /// failure is ignored.
    fn save(&self, s: &State) -> Result<(), String> {
        s.save(&self.state_file)?;
        if let Err(err) = self.adapters.api.put_state(s) {
            tracing::debug!("the API was not told the state: {err}");
        }
        Ok(())
    }
    fn check_cloud(&self, installed_version: &str) -> Result<Offer, CloudError> {
        self.adapters.cloud.check(installed_version)
    }
    fn report_to_cloud(&self, outcome: &Outcome) {
        self.adapters.cloud.report(outcome);
    }
    fn free_space(&self) -> Result<(), String> {
        self.adapters.packages.free_space()
    }
    fn lake_point(&self) -> Result<updater::engine::LakePoint, String> {
        self.adapters.api.lake_point()
    }
    fn lake_rollback(
        &self,
        id: &str,
        action: updater::engine::LakeAction,
    ) -> Result<updater::engine::LakePoint, String> {
        self.adapters.api.lake_rollback(id, action)
    }
    fn role_backup_room(&self, lake_apart: bool) -> Result<(), String> {
        if lake_apart {
            // A copy is kept apart instead: the lake is not dumped.
            return Ok(());
        }
        match self.adapters.api.lake_disks() {
            Ok(disks) => crate::lake_room::before_update(&disks),
            Err(e) => {
                tracing::debug!("the lake machines' room was not asked: {e}");
                Ok(())
            }
        }
    }
    fn download_package(&self, offer: &Offer, p: &OfferedPackage) -> Result<PathBuf, String> {
        self.adapters.cloud.download_package(offer, p)
    }
    fn pull_images(&self, offer: &Offer) -> Result<(), String> {
        self.adapters.cloud.pull_images(offer)
    }
    fn check_packages(&self, packages: &[ModulePackage]) -> Result<(), String> {
        let mut release = Vec::new();
        for p in packages {
            if let Some(m) = self.adapters.packages.module_manifest(&p.path)? {
                release.push(m);
            }
        }
        let skews = module_manifest::skewed(&release);
        if !skews.is_empty() {
            return Err(format!(
                "a required capability's version differs from its provider's: {}",
                skews.join("; ")
            ));
        }
        // Each module's range of the core's versions (`requires.core`),
        // against the core it would run with: refused here, before any
        // drain, as `qd module add` refuses it (decision 0029 point 3).
        let installed_core = if release.iter().any(|m| m.name == module_manifest::CORE) {
            None
        } else {
            self.adapters
                .compose
                .manifest(module_manifest::CORE)
                .ok()
                .flatten()
        };
        let unmet = module_manifest::core_unmet_in_release(&release, installed_core.as_ref());
        if unmet.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "a module requires another version of the core: {}",
                unmet.join("; ")
            ))
        }
    }
    fn download_agent(&self, agent: &updater::engine::OfferedAgent) -> Result<PathBuf, String> {
        self.adapters.cloud.download_agent(agent)
    }
    fn agent_step(&self, agent: &updater::state::TargetAgent) -> updater::engine::AgentStep {
        use updater::engine::AgentStep;
        let Some(me) = &self.self_update else {
            return AgentStep::Current;
        };
        let step = me.step(agent);
        if step == AgentStep::Restart {
            self.restart.set(true);
        }
        step
    }
    fn restart_requested(&self) -> bool {
        self.restart.get()
    }
    fn orders(&self) -> Orders {
        self.adapters.api.orders()
    }
    fn maintenance(&self, reason: Option<&str>, lasts: Duration) -> Result<(), String> {
        self.adapters.api.maintenance(reason, lasts)
    }
    fn drain(&self, horizon: Duration) -> Result<Drain, String> {
        self.adapters.api.drain(horizon)
    }
    fn installed(&self) -> Result<Installed, String> {
        self.adapters.compose.installed()
    }
    fn replicas(&self) -> Result<Vec<Replica>, String> {
        crate::replicas::of_installed(self.adapters.compose.as_ref(), self.adapters.api.as_ref())
    }
    fn report_replica_refused(&self, outcome: &Outcome) {
        self.adapters.cloud.report_replica_refused(outcome);
    }
    fn back_up(&self, dump: &[Replica]) -> Result<PathBuf, String> {
        self.adapters.database.back_up(dump)
    }
    /// The core asked for every role's volume (decision 0020); once all
    /// are checked, the backup's list names each machine's dump.
    fn role_backup(&self, id: &str, dump: &[Replica]) -> Result<RoleBackup, String> {
        let a = &self.adapters;
        let (state, pieces) =
            crate::role_backups::ask(a.compose.as_ref(), a.api.as_ref(), id, dump)?;
        if state == RoleBackup::Checked {
            a.database.list_role_pieces(id, &pieces)?;
            for p in &pieces {
                tracing::info!(
                    phase = "backing_up",
                    module = %p.module,
                    machine = %p.machine,
                    volume = %p.volume,
                    bytes = p.bytes,
                    "a role's volume dumped and checked on its machine"
                );
            }
        }
        Ok(state)
    }
    fn save_package(&self, module: &str, version: &str) -> Result<(PathBuf, Vec<String>), String> {
        self.adapters.packages.save(module, version)
    }
    fn manifest(&self, package: &Path) -> Result<Vec<String>, String> {
        self.adapters.packages.manifest(package)
    }
    fn put_package(&self, module: &str, package: &Path, remove: &[String]) -> Result<(), String> {
        self.adapters.packages.put(module, package, remove)?;
        let mut order = self.put_order.borrow_mut();
        order.retain(|m| m != module);
        order.push(module.into());
        Ok(())
    }
    fn put_version(&self, version: &str, modules: &Modules) -> Result<(), String> {
        let order = std::mem::take(&mut *self.put_order.borrow_mut());
        let compose = &self.adapters.compose;
        let order = crate::start_order::manifests_core_first(order, |m| compose.manifest(m))?;
        self.modules_untold.set(true);
        self.adapters
            .compose
            .put_version(version, modules, &order)?;
        // Going back after a PostgreSQL major upgrade: the old volume in
        // use again before anything starts (sdk decision 0030).
        self.adapters.database.follow_major()?;
        Ok(())
    }
    /// Steps 4 to 6 of decision 0009's point 7 for `module`'s package, as
    /// `add` runs them, when its manifest asks for anything: its features
    /// checked, then its secrets, database and clients (the engine's state
    /// is the record: no progress file).
    fn provision(&self, module: &str) -> Result<(), String> {
        use crate::modules::provision;
        let compose = &self.adapters.compose;
        let Some(m) = compose.manifest(module)? else {
            return Ok(());
        };
        if !provision::provides_anything(&m) && m.permissions.is_none() {
            return Ok(());
        }
        let p = self.adapters.provision.as_ref();
        if m.oidc.is_some() || m.permissions.is_some() || m.stores().next().is_some() {
            provision::check_features(&m, &p.features()?)?;
        }
        if !provision::provides_anything(&m) {
            return Ok(());
        }
        let mut manifests = Vec::new();
        for name in compose.installed()?.modules.keys() {
            manifests.extend(compose.manifest(name)?);
        }
        let audiences = provision::audiences(&m, &manifests)?;
        let consumed = crate::modules::endpoints::consumed(&m, &manifests);
        provision::provision(p, &m, &audiences, &consumed, &mut |_| Ok(()))
    }
    /// The installed version's modules started, then government-data told
    /// which they are (after an install and after going back alike).
    fn start(&self) -> Result<(), String> {
        let started = self.adapters.compose.start();
        self.tell_modules();
        started
    }
    /// government-data answers (the expected version, if one is given), then
    /// every module is healthy.
    fn healthy(&self, version: Option<&str>) -> Result<(), String> {
        let answering = self.adapters.api.version()?;
        if let Some(expected) = version {
            if answering != expected {
                return Err(format!("{answering} answers, not {expected}"));
            }
        }
        self.adapters.compose.modules_healthy()
    }
    /// The joined machines, once the core knows the installed modules and
    /// holds the registry's token (a core restarted by the start has
    /// neither until told again: done here, else the machines could not
    /// take the version before the next round); `None` from a core without
    /// `role-rollout`.
    /// Each installed module's declared role its `compose.yml`, `.env`
    /// and package cannot tell (read again here, as the modules were told).
    fn untold_roles(&self) -> Vec<String> {
        let compose = &self.adapters.compose;
        let Ok(i) = compose.installed() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for name in i.modules.keys() {
            let Ok(Some(manifest)) = compose.manifest(name) else {
                continue;
            };
            for (role, why) in compose.untold_roles(name, &manifest) {
                out.push(format!("{name}'s role {role} ({why})"));
            }
        }
        out
    }
    fn machines(&self) -> Result<Option<Vec<updater::engine::Machine>>, String> {
        let features = self.adapters.api.features()?;
        if !features.has(Features::ROLE_ROLLOUT) {
            return Ok(None);
        }
        self.keep_told(self.now());
        if self.modules_untold.get() {
            return Err("the core has not been told the installed modules yet".into());
        }
        let machines = self.adapters.api.rollout()?;
        let mut kept = self.machine_logs.borrow_mut();
        for m in &machines {
            let (updater::engine::MachineState::Failed(_), Some(logs)) = (&m.state, &m.logs) else {
                continue;
            };
            let block = on_machine(logs, &m.name);
            if !kept.contains(&block) {
                tracing::warn!(
                    machine = %m.name,
                    role = %m.role,
                    lines = %logs,
                    "a joined machine's failing container's last lines"
                );
                kept.push(block);
            }
        }
        Ok(Some(machines))
    }
    /// Nothing connected while it is restored: every module is stopped
    /// first; the engine starts them after. A restore that fails leaves
    /// every module stopped (decision 0003 point 5): the database's own
    /// service, brought up to restore, is stopped again, nothing starts in
    /// a mixed state, and the engine reports it for a person.
    fn restore_database(&self, backup: &Path) -> Result<(), String> {
        self.adapters.compose.stop()?;
        let Err(failed) = self.adapters.database.restore(backup) else {
            return Ok(());
        };
        match self.adapters.compose.stop() {
            Ok(()) => Err(format!(
                "{failed}; every module is left stopped for a person to intervene"
            )),
            Err(stop) => Err(format!(
                "{failed}; stopping every module after it failed too ({stop})"
            )),
        }
    }
    /// The core's module alone, as a start brings it up, then waited for
    /// until it answers (at most 3 minutes), told the installed modules and
    /// handed the registry's token (the service's host, or `qd restore`'s):
    /// the lake's copy kept apart takes the lake back through it before the
    /// other modules start, and the lake machines only report (their DRBD
    /// state, which the core moves the copy on from) once it can grant
    /// their role again (a core just restarted holds no registry token
    /// until told).
    fn lake_moved(&self) {
        if let Some(paths) = &self.names {
            crate::service::sync_module_hosts(paths);
        }
    }
    fn start_core(&self) -> Result<(), String> {
        self.adapters.compose.start_module(crate::CORE)?;
        let mut last = String::new();
        for _ in 0..36 {
            match self.put_modules() {
                Ok(()) => {
                    self.modules_untold.set(false);
                    self.told_anew.set(true);
                    if let Some(r) = &self.registry {
                        r.supply.again_now();
                        crate::service::supply_registry(&r.supply, &r.pair, Utc::now());
                    }
                    return Ok(());
                }
                Err(e) => last = e,
            }
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        Err(format!(
            "the core did not answer or was not told the modules in 3 minutes ({last})"
        ))
    }
    /// A new PostgreSQL major (sdk decision 0030): planned (refused with
    /// nothing stopped), every module stopped so nothing writes, then the
    /// dump and reload; a failure leaves every module stopped for going
    /// back, which starts them.
    fn upgrade_database(
        &self,
        version: &str,
        previous: &Modules,
        target: &Modules,
    ) -> Result<Option<String>, String> {
        let Some(plan) = self.adapters.database.major_plan(previous, target)? else {
            return Ok(None);
        };
        tracing::warn!(
            version,
            phase = "upgrading_database",
            from = plan.from.major,
            to = plan.to.major,
            data_kib = plan.size_kib,
            "PostgreSQL {} → {}: every module stops while its data is dumped and reloaded",
            plan.from.major,
            plan.to.major
        );
        let t = std::time::Instant::now();
        self.adapters.compose.stop()?;
        tracing::info!(
            version,
            phase = "upgrading_database",
            step = "stopping the writers",
            duration_ms = crate::log_tail::millis(t),
            "every module stopped"
        );
        self.adapters
            .database
            .upgrade_major(version, &plan)
            .map(Some)
    }
    fn database_note(&self, version: &str) -> Option<String> {
        self.adapters.database.major_note(version)
    }
    fn install_commands(&self) -> Result<(), String> {
        self.adapters.packages.install_commands()
    }
    /// The master's failing containers' lines, then the joined machines'.
    fn failure_logs(&self) -> Vec<String> {
        let mut all = self.adapters.compose.take_failure_logs();
        all.append(&mut self.machine_logs.borrow_mut());
        all
    }
}

/// A machine's block, its heading naming the machine: `Last lines of X
/// (state):` → `Last lines of X (state) on lake-1:`.
fn on_machine(logs: &str, machine: &str) -> String {
    match logs.split_once(":\n") {
        Some((head, rest)) if head.starts_with("Last lines of ") => {
            format!("{head} on {machine}:\n{rest}")
        }
        _ => format!("Last lines on {machine}:\n{logs}"),
    }
}
