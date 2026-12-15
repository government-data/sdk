//! `qd module add|remove` (decision 0002 step 9 and its amendment of
//! 2026-11-23, point 6): a module of the installed platform version added
//! to the installation, or removed from it, with the checks of
//! `module-manifest`.
//!
//! - **add** takes the module at the installed platform version from the
//!   signed index, refuses it when a capability it requires is not met (an
//!   optional one warns), puts its package and images, brings it up, writes
//!   its route, waits for its health and tells government-data.
//! - **remove** refuses while an installed module requires a capability
//!   only this one provides (naming both), or while an installed module
//!   refuses it ([`removal`], decision 0015); otherwise it brings it down
//!   (its volumes kept), takes it out of what is installed, removes its
//!   route and tells government-data. Its package, `.env` and data stay.
//!
//! What a module gets (decision 0009, [`provision`]): at `add`, its secret
//! files, its role and databases and its OIDC clients, each step written
//! to its progress file before it runs, so a later `add` resumes; at
//! `remove`, its clients disabled and its role without `LOGIN`, every
//! secret and database kept for an `add` afterwards. Both are audited.
//!
//! Both run under the agent's lock (the service stopped) and only while no
//! update runs; a version prepared before is set back to idle, to be
//! prepared again with the modules installed now (decision 0003).

use std::path::{Path, PathBuf};

use module_manifest::{lost_on_removal, unmet, Manifest};
use updater::engine::{Installed, Offer, OfferedPackage};
use updater::state::Modules;

use crate::CORE;

pub mod adapters;
pub mod endpoints;
pub mod lake;
pub mod provision;
pub mod provisioner;
pub mod purge;
mod purge_files;
pub mod removal;
pub mod rotate;

pub use provision::{Progress, Provision};

/// What `add` and `remove` act on.
pub trait ModuleHost {
    /// Refuse while an update runs; a prepared version goes back to idle.
    fn no_update_running(&self) -> Result<(), String>;
    /// The installed platform version, its modules and their start order.
    fn installed(&self) -> Result<(Installed, Vec<String>), String>;
    /// An installed module's manifest.
    fn manifest(&self, module: &str) -> Result<Option<Manifest>, String>;
    /// The signed index's platform version `version`.
    fn offer(&self, version: &str) -> Result<Offer, String>;
    fn download(&self, offer: &Offer, package: &OfferedPackage) -> Result<PathBuf, String>;
    /// The manifest inside a downloaded package.
    fn package_manifest(&self, package: &Path) -> Result<Option<Manifest>, String>;
    fn pull_images(&self, offer: &Offer) -> Result<(), String>;
    fn put_package(&self, module: &str, package: &Path) -> Result<(), String>;
    /// Record `modules` as installed at `version`, starting in `order`.
    fn put_modules(&self, version: &str, modules: &Modules, order: &[String])
        -> Result<(), String>;
    fn up(&self, module: &str) -> Result<(), String>;
    fn down(&self, module: &str) -> Result<(), String>;
    fn healthy(&self, module: &str) -> Result<(), String>;
    /// Every installed module's route written, the others' removed.
    fn routes(&self) -> Result<(), String>;
    /// Tell government-data the installed modules.
    fn tell_core(&self) -> Result<(), String>;
    /// What a module gets: secrets, database, clients (decision 0009).
    fn provision(&self) -> &dyn Provision;
    /// A module operation's report to AWS (decision 0009, point 9): `kind`
    /// as `aws::reports::MODULE_KINDS`, at the installed `platform`
    /// version; if it cannot be written, it does not matter.
    fn report(&self, kind: &str, platform: &str, module: &str, version: &str, detail: &str);
}

/// What a command did: its warnings, for the person.
pub type Warnings = Vec<String>;

/// What `add` did: its warnings and what the module got
/// ([`provision::gets`]), for the person.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Added {
    pub warnings: Warnings,
    pub gets: Vec<String>,
}

/// Add `module` at the installed platform version; with a progress file
/// of an `add` that stopped, resume it (every step runs again, changing
/// nothing that is done).
pub fn add(host: &dyn ModuleHost, module: &str) -> Result<Added, String> {
    host.no_update_running()?;
    let p = host.provision();
    let resuming = match p.progress(module)? {
        Some(pr) if pr.operation == "purging" => {
            return Err(format!(
                "a purge of {module} is under way: run qd module purge {module} again"
            ))
        }
        Some(pr) => pr.operation == "adding",
        None => false,
    };
    let (installed, order) = host.installed()?;
    if installed.modules.contains_key(module) && !resuming {
        return Err(format!("{module} is already installed"));
    }
    let offer = only(host.offer(&installed.version)?, module).ok_or_else(|| {
        format!(
            "the platform version {} has no module {module}",
            installed.version
        )
    })?;
    let package = host.download(&offer, &offer.packages[0])?;
    let manifest = host
        .package_manifest(&package)?
        .ok_or_else(|| format!("{module}'s package has no module.yaml"))?;
    if manifest.name != module {
        return Err(format!(
            "{module}'s package is the module {:?}",
            manifest.name
        ));
    }
    let others = installed.modules.keys().filter(|m| *m != module);
    let manifests = manifests(host, others)?;
    let mut warnings = requirements(&manifest, &manifests)?;
    let stores = manifest.stores().next().is_some();
    if manifest.oidc.is_some() || manifest.permissions.is_some() || stores {
        provision::check_features(&manifest, &p.features()?)?;
    }
    if manifest.declares_events() {
        warnings.extend(provision::events_warning(&manifest, p.features()));
    }
    let audiences = provision::audiences(&manifest, &manifests)?;
    let consumed = endpoints::consumed(&manifest, &manifests);
    let version = manifest.version.to_string();
    let step = std::cell::RefCell::new(String::from("prepared"));
    let mut save = |s: &str| {
        *step.borrow_mut() = s.to_string();
        p.save_progress(
            module,
            &Progress {
                operation: "adding".into(),
                version: version.clone(),
                step: s.into(),
            },
        )
    };
    let added = (|| {
        host.pull_images(&offer)?;
        host.put_package(module, &package)?;
        save("prepared")?;
        if provision::provides_anything(&manifest) {
            provision::provision(p, &manifest, &audiences, &consumed, &mut save)?;
        }
        save("started")?;
        let mut modules = installed.modules.clone();
        modules.extend(offer.modules.clone());
        let mut order = order;
        order.retain(|m| m != module);
        order.push(module.to_string());
        host.put_modules(&installed.version, &modules, &order)?;
        host.up(module)?;
        host.routes()?;
        host.healthy(module)
    })();
    if let Err(err) = added {
        let at = step.borrow().clone();
        p.audit(&provision::event(
            "ModuleAdded",
            module,
            &version,
            Some((&at, &err)),
        ));
        host.report(
            "module_add_failed",
            &installed.version,
            module,
            &version,
            &err,
        );
        return Err(format!(
            "{err} ({module} stopped at {at}: qd module add {module} resumes it)"
        ));
    }
    tell(host, &mut warnings);
    p.audit(&provision::event("ModuleAdded", module, &version, None));
    host.report("module_added", &installed.version, module, &version, "");
    p.clear_progress(module)?;
    let gets = provision::gets(&manifest, &audiences);
    Ok(Added { warnings, gets })
}

/// The warnings of `m`'s optional requirements that `installed` does not
/// meet; refused when a required one is not met.
fn requirements(m: &Manifest, installed: &[Manifest]) -> Result<Warnings, String> {
    let mut warnings = Vec::new();
    let mut missing: Vec<String> = module_manifest::core_unmet(m, installed)
        .into_iter()
        .collect();
    for u in unmet(m, installed) {
        let what = format!(
            "{} requires {} {} ({:?})",
            m.name, u.capability, u.version, u.why
        );
        if u.optional {
            warnings.push(format!("{what}: optional, added without it"));
        } else {
            missing.push(what);
        }
    }
    if missing.is_empty() {
        Ok(warnings)
    } else {
        Err(format!("not added: {}", missing.join("; ")))
    }
}

/// Refused while an approved joined machine holds one of `m`'s roles: its
/// services run there, and the machine would keep a role whose module the
/// core no longer knows. The machine is retired first (Settings →
/// Machines). A core without `role-rollout` cannot say (not asked); one
/// that does not answer refuses it ("when in doubt, keep it").
fn held_by_machines(p: &dyn Provision, m: &Manifest) -> Result<(), String> {
    let roles: Vec<&str> = m
        .topology
        .as_ref()
        .map(|t| t.roles.iter().map(|r| r.name.as_str()).collect())
        .unwrap_or_default();
    if roles.is_empty() {
        return Ok(());
    }
    let machines = p.approved_machines().map_err(|e| {
        format!(
            "not removed: which machines hold {}'s roles could not be asked ({e}); try again",
            m.name
        )
    })?;
    let held: Vec<String> = machines
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, role)| roles.contains(&role.as_str()))
        .map(|(name, role)| format!("{name} ({role})"))
        .collect();
    if held.is_empty() {
        return Ok(());
    }
    Err(format!(
        "not removed: {} runs on the approved machines {}: retire them first",
        m.name,
        held.join(", ")
    ))
}

/// Remove `module`, keeping its data, its secrets, its role and its
/// databases; its clients disabled and its role without `LOGIN`. An `add`
/// that stopped is undone as far as it went.
pub fn remove(host: &dyn ModuleHost, module: &str) -> Result<Warnings, String> {
    host.no_update_running()?;
    let p = host.provision();
    let progress = p.progress(module)?;
    let (installed, order) = host.installed()?;
    let is_installed = installed.modules.contains_key(module);
    let adding = progress.as_ref().is_some_and(|pr| pr.operation == "adding");
    if !is_installed && !adding {
        return Err(format!("{module} is not installed"));
    }
    if module == CORE {
        return Err(format!("{CORE} is the core: it cannot be removed"));
    }
    let manifests = manifests(host, installed.modules.keys())?;
    let mut warnings = Vec::new();
    let mut refused = Vec::new();
    for l in lost_on_removal(module, &manifests) {
        let what = format!(
            "{} requires {} {} from {module}",
            l.module, l.capability, l.version
        );
        if l.optional {
            warnings.push(format!("{what}: optional, it goes on without it"));
        } else {
            refused.push(what);
        }
    }
    if !refused.is_empty() {
        return Err(format!("not removed: {}", refused.join("; ")));
    }
    let manifest = host.manifest(module)?;
    if let Some(m) = &manifest {
        held_by_machines(p, m)?;
    }
    if is_installed {
        removal::check(host, module, manifest.as_ref(), &manifests)?;
    }
    host.down(module)?;
    if is_installed {
        let mut modules = installed.modules.clone();
        modules.remove(module);
        let order: Vec<String> = order.into_iter().filter(|m| m != module).collect();
        host.put_modules(&installed.version, &modules, &order)?;
    }
    host.routes()?;
    let mut left = false;
    if let Some(m) = &manifest {
        left = provision::deprovision(p, m, &mut warnings)?;
    }
    tell(host, &mut warnings);
    let version = manifest
        .as_ref()
        .map(|m| m.version.to_string())
        .unwrap_or_default();
    p.audit(&provision::event("ModuleRemoved", module, &version, None));
    host.report("module_removed", &installed.version, module, &version, "");
    if left {
        p.save_progress(
            module,
            &Progress {
                operation: "removing".into(),
                version,
                step: "clients".into(),
            },
        )?;
    } else {
        p.clear_progress(module)?;
    }
    Ok(warnings)
}

/// `offer` with `module` alone; none when the version does not have it.
fn only(mut offer: Offer, module: &str) -> Option<Offer> {
    let entry = offer.modules.remove(module)?;
    let package = offer.packages.into_iter().find(|p| p.module == module)?;
    offer.modules = Modules::from([(module.to_string(), entry)]);
    offer.packages = vec![package];
    Some(offer)
}

fn manifests<'a>(
    host: &dyn ModuleHost,
    modules: impl Iterator<Item = &'a String>,
) -> Result<Vec<Manifest>, String> {
    let mut all = Vec::new();
    for m in modules {
        all.extend(host.manifest(m)?);
    }
    Ok(all)
}

/// Telling government-data may fail (the service tells it when it starts).
fn tell(host: &dyn ModuleHost, warnings: &mut Warnings) {
    if let Err(err) = host.tell_core() {
        warnings.push(format!(
            "government-data was not told the modules ({err}); the service tells it when it starts"
        ));
    }
}

#[cfg(test)]
mod fake_provision;
#[cfg(test)]
mod lake_tests;
#[cfg(test)]
mod provision_tests;
#[cfg(test)]
mod tests;
