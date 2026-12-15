//! The [`Installer`] made of the adapters that update an installation:
//! `AwsCloud`, `PackageFiles` and `DockerCompose` for choosing, preparing
//! and starting; the real host (with `UpdaterApi`) for verifying. The host
//! is built only then: its `updater/v1` client needs the internal
//! certificate, which the installer issues between the two phases.

use std::path::{Path, PathBuf};
use std::time::Duration;

use updater::engine::{CloudError, Host, Offer, OfferedPackage};
use updater::state::Modules;

use super::{CallError, Files, Installer};
use crate::aws::cloud::AwsCloud;
use crate::compose::DockerCompose;
use crate::config::Config;
use crate::host::{Cloud, Compose, Packages};
use crate::package_files::PackageFiles;
use crate::paths::Paths;

/// The installation's adapters, at `paths`.
pub struct Adapters {
    paths: Paths,
    cloud: AwsCloud,
    packages: PackageFiles,
    compose: DockerCompose,
    /// The agent's helper image, for the PostgreSQL adapter.
    helper: String,
}

impl std::fmt::Debug for Adapters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Adapters")
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

impl Adapters {
    /// From the settings and the installation's files.
    pub fn new(paths: &Paths) -> Result<Self, String> {
        let config = Config::load(&paths.config_file())?;
        Ok(Self {
            paths: paths.clone(),
            cloud: AwsCloud::from_config(&config, paths)?,
            packages: PackageFiles::new(paths),
            compose: DockerCompose::new(paths),
            helper: config.helper_image(),
        })
    }
}

/// The files `install` looks at, at `paths`.
pub fn files(paths: &Paths) -> Files {
    Files {
        installed: paths.installed_record(),
        progress: paths.install_progress(),
    }
}

impl Installer for Adapters {
    fn choose(&self, version: Option<&str>) -> Result<Offer, CloudError> {
        self.cloud.choose(version)
    }
    fn download_package(&self, o: &Offer, p: &OfferedPackage) -> Result<PathBuf, String> {
        self.cloud.download_package(o, p)
    }
    fn pull_images(&self, o: &Offer) -> Result<(), String> {
        self.cloud.pull_images(o)
    }
    /// Nothing was installed: no file to remove.
    fn put_package(&self, module: &str, package: &Path) -> Result<(), String> {
        self.packages.put(module, package, &[])
    }
    fn put_version(&self, v: &str, modules: &Modules, order: &[String]) -> Result<(), String> {
        Compose::put_version(&self.compose, v, modules, order)
    }
    /// Each module that needs nothing from the core, in order, provisioned
    /// first when it asks for anything (without the core: secrets and
    /// the installation's values), then up; then every route.
    fn start(&self) -> Result<(), String> {
        use crate::modules::provision;
        let local = crate::modules::provisioner::Provisioner::new(&self.paths, None, &self.helper);
        let order = self.compose.order()?;
        let mut manifests = Vec::new();
        for module in &order {
            manifests.extend(Compose::manifest(&self.compose, module)?);
        }
        for module in order {
            let Some(m) = Compose::manifest(&self.compose, &module)? else {
                self.compose.up_one(&module)?;
                continue;
            };
            if provision::needs_core(&m) {
                continue;
            }
            if provision::provides_anything(&m) {
                let consumed = crate::modules::endpoints::consumed(&m, &manifests);
                provision::provision(&local, &m, &[], &consumed, &mut |_| Ok(()))
                    .map_err(|e| format!("{module}: {e}"))?;
            }
            self.compose.up_one(&module)?;
            crate::progress!("{module}: started");
        }
        self.compose.sync_routes()
    }
    /// Each module that needs the core, in order, provisioned by the real
    /// host as an update's apply does, then up; then every route.
    fn provision(&self) -> Result<(), CallError> {
        let host = crate::service::assemble(&self.paths).map_err(CallError::Failed)?;
        let order = self.compose.order().map_err(CallError::Failed)?;
        for module in order {
            let needs = Compose::manifest(&self.compose, &module)
                .map_err(CallError::Failed)?
                .is_some_and(|m| crate::modules::provision::needs_core(&m));
            if needs {
                host.provision(&module)
                    .map_err(|e| call_error(format!("{module}: {e}")))?;
                self.compose.up_one(&module).map_err(CallError::Failed)?;
                crate::progress!("{module}: provisioned and started");
                // The secrets its provision wrote (an OIDC client's) go to
                // its roles' machines now: a later module may wait for one
                // of them (observability for the lake's stores).
                if let Err(e) = host.put_modules() {
                    tracing::warn!("{module}: its roles' secrets not handed yet: {e}");
                }
            }
        }
        self.compose.sync_routes().map_err(CallError::Failed)
    }
    fn internal_certificate(&self) -> bool {
        self.paths.internal_certificate().exists()
    }
    fn healthy(&self, version: &str) -> Result<(), CallError> {
        let host = crate::service::assemble(&self.paths).map_err(CallError::Failed)?;
        // The core answers its module's version, which a platform version
        // need not share (as the update engine checks it).
        let modules = DockerCompose::installed(&self.compose)
            .map(|i| i.modules)
            .unwrap_or_default();
        let expected = updater::state::core_version(version, &modules);
        host.healthy(Some(expected)).map_err(call_error)
    }
    fn tell_modules(&self) -> Result<(), CallError> {
        let host = crate::service::assemble(&self.paths).map_err(CallError::Failed)?;
        host.put_modules().map_err(call_error)
    }
    fn tell_modules_early(&self) {
        // The core may not answer yet (its first start): asked again for up
        // to the answer window, so the modules' roles can be joined while
        // provisioning waits for a lake machine. Still only logged if never.
        let host = match crate::service::assemble(&self.paths) {
            Ok(host) => host,
            Err(err) => {
                tracing::warn!("government-data was not told the installed modules: {err}");
                return;
            }
        };
        let mut waited = std::time::Duration::ZERO;
        loop {
            match host.put_modules() {
                Ok(()) => return host.tell_modules(),
                Err(err) if waited >= super::ANSWER_WITHIN => {
                    tracing::warn!("government-data was not told the installed modules: {err}");
                    return;
                }
                Err(_) => {
                    std::thread::sleep(super::ANSWER_EVERY);
                    waited += super::ANSWER_EVERY;
                }
            }
        }
    }
    fn hand_registry_token(&self) {
        match crate::service::registry(&self.paths) {
            Ok(registry) => {
                let supply = crate::registry::Supply::default();
                crate::service::supply_registry(&supply, &registry, chrono::Utc::now());
            }
            Err(err) => {
                tracing::warn!("the registry's token was not handed to the core: {err}");
            }
        }
    }
    fn sync_module_hosts(&self) {
        crate::service::sync_module_hosts(&self.paths);
    }
    fn wait(&self, d: Duration) {
        std::thread::sleep(d);
    }
    fn report(&self, version: &str, failed: Option<&str>) {
        self.cloud.report_install(version, failed);
    }
}

/// A `updater/v1` call's error: [`CallError::NoAnswer`] when government-data
/// did not answer it.
fn call_error(err: String) -> CallError {
    if crate::api::no_answer(&err) {
        CallError::NoAnswer(err)
    } else {
        CallError::Failed(err)
    }
}
