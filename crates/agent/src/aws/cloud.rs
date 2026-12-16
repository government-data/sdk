//! The release origin as the host's [`Cloud`] (decisions 0001 step 5,
//! 0003 step 6, 0033): the signed index, the packages, the images and the
//! reports, through the origin's store and registry, whatever they are.

use std::path::PathBuf;

use index_model::IndexKey;
use updater::engine::{is_newer, CloudError, Offer, OfferedPackage};
use updater::state::Outcome;

use super::client::AwsError;
use super::images::{pull_all, Docker, ImagePuller};
use super::index::{first, offer, IndexReader};
use super::packages::download;
use super::reports::{Report, ReportModule, FORMAT, MODULE_KINDS, REPLICA_REFUSED};
use crate::config::Config;
use crate::host::Cloud;
use crate::paths::Paths;
use crate::source::images::{ImageSource, PullCredential};
use crate::source::secrets::Secrets;
use crate::source::store::OriginStore;

/// Every piece of the origin the agent uses.
pub struct OriginCloud {
    pub installation: String,
    pub store: Box<dyn OriginStore>,
    pub images: Box<dyn ImageSource>,
    pub index: IndexReader,
    pub packages_dir: PathBuf,
    /// Where the release's agents are kept (gap 6).
    pub agents_dir: PathBuf,
    pub puller: Box<dyn ImagePuller>,
    /// The images the agent itself runs, pulled with every version's: the
    /// helper image that empties a volume before a restore.
    pub tools: Vec<String>,
}

/// Its name before decision 0033.
pub type AwsCloud = OriginCloud;

impl std::fmt::Debug for OriginCloud {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OriginCloud")
            .field("installation", &self.installation)
            .field("store", &self.store.describe())
            .field("images", &self.images.kind())
            .finish_non_exhaustive()
    }
}

impl OriginCloud {
    /// From the settings and the installation's files: the enrolment
    /// certificate and key, the pinned index key and the origin's secrets.
    pub fn from_config(config: &Config, paths: &Paths) -> Result<Self, String> {
        let pem = std::fs::read_to_string(paths.index_key())
            .map_err(|e| format!("the pinned index key {}: {e}", paths.index_key().display()))?;
        let key = IndexKey::from_public_key_pem(&pem).map_err(|e| e.to_string())?;
        let secrets = Secrets::load(paths)?;
        let opened = crate::source::open(&config.origin, paths, &secrets)?;
        // The development mode (decision 0023): an emulator's endpoint and
        // the environment's credentials, only while its variable is set.
        // On standard error, which every command has (`check` sets up no
        // log) and the service's journal keeps.
        if let Some(dev) = &opened.dev {
            eprintln!("warning: {}", dev.warning());
        }
        Ok(Self {
            installation: config.installation.clone(),
            store: opened.store,
            images: opened.images,
            index: IndexReader {
                channel: config.channel,
                key,
                seen: paths.index_seen(),
                origin: Some(paths.clone()),
            },
            packages_dir: paths.packages_dir(),
            agents_dir: paths.agents_dir(),
            puller: Box::new(Docker::default()),
            tools: vec![config.helper_image_in(opened.dev.as_ref())],
        })
    }

    /// `image`, one the agent itself runs (the config kit's, for `qd config
    /// seed`), pulled now with a credential asked now; it must be in the
    /// origin's registry and pinned by digest, as a version's images.
    pub fn pull_tool(&self, image: &str) -> Result<(), String> {
        let auth = self.credential()?;
        let ours = image
            .strip_prefix(auth.registry.trim_end_matches('/'))
            .is_some_and(|rest| rest.starts_with('/'));
        if !ours {
            return Err(format!("{image} is not in the installation's registry"));
        }
        crate::config::check_pinned(image).map_err(|why| format!("{image}: {why}"))?;
        self.puller.pull(&auth, &[image.to_string()])
    }

    /// The registry's credential as an offer carries it.
    fn registry_of(&self) -> Result<(String, String, String), CloudError> {
        let c = self.images.credential().map_err(registry)?;
        let (user, password) = c.login.unwrap_or_default();
        Ok((c.registry, user, password))
    }

    fn credential(&self) -> Result<PullCredential, String> {
        self.images
            .credential()
            .map_err(|e| format!("the registry's credential: {e}"))
    }
}

impl OriginCloud {
    /// The first installation's version from the verified index
    /// ([`first`]), with the registry's credential to pull its images.
    pub fn choose(&self, version: Option<&str>) -> Result<Offer, CloudError> {
        let index = self.index.read(self.store.as_ref())?;
        let mut o = first(&index, version, &self.installation)?;
        o.registry = Some(self.registry_of()?);
        Ok(o)
    }

    /// The channel the installation follows, as reports name it.
    fn channel(&self) -> &'static str {
        super::index::channel_name(self.index.channel)
    }

    /// A report of kind `install`, or `install_failed` with where it
    /// stopped and why; if it cannot be written, it does not matter.
    pub fn report_install(&self, version: &str, failed: Option<&str>) {
        let report = Report {
            format: FORMAT,
            installation: &self.installation,
            channel: Some(self.channel()),
            agent: env!("CARGO_PKG_VERSION"),
            kind: if failed.is_some() {
                "install_failed"
            } else {
                "install"
            },
            version,
            from: "",
            at: chrono::Utc::now(),
            detail: failed.unwrap_or(""),
            module: None,
        };
        match report.write(self.store.as_ref()) {
            Ok(Some(key)) => tracing::info!("reported {key}"),
            Ok(None) => tracing::debug!("the origin takes no report"),
            Err(err) => tracing::warn!("could not report the install: {err}"),
        }
    }

    /// Write `report` with the channel; if it cannot be written, it does
    /// not matter.
    fn write_report(&self, mut report: Report<'_>) {
        report.channel = Some(self.channel());
        match report.write(self.store.as_ref()) {
            Ok(Some(key)) => tracing::info!("reported {key}"),
            Ok(None) => tracing::debug!("the origin takes no report"),
            Err(err) => tracing::warn!("could not report the outcome: {err}"),
        }
    }

    /// A module operation's report (decision 0009): `kind` one of
    /// [`MODULE_KINDS`], `platform` the installed platform version (as
    /// `version` and `from`), `detail` the agent's error text; if it cannot
    /// be written, it does not matter.
    pub fn report_module(&self, kind: &str, platform: &str, module: (&str, &str), detail: &str) {
        debug_assert!(MODULE_KINDS.contains(&kind));
        let report = Report {
            format: FORMAT,
            installation: &self.installation,
            channel: Some(self.channel()),
            agent: env!("CARGO_PKG_VERSION"),
            kind,
            version: platform,
            from: platform,
            at: chrono::Utc::now(),
            detail,
            module: Some(ReportModule {
                name: module.0,
                version: module.1,
            }),
        };
        match report.write(self.store.as_ref()) {
            Ok(Some(key)) => tracing::info!("reported {key}"),
            Ok(None) => tracing::debug!("the origin takes no report"),
            Err(err) => tracing::warn!("could not report the module operation: {err}"),
        }
    }
}

fn registry(e: AwsError) -> CloudError {
    match e {
        AwsError::Denied(m) => CloudError::Rejected(m),
        AwsError::Unavailable(m) | AwsError::Failed(m) => CloudError::Network(m),
    }
}

impl Cloud for OriginCloud {
    /// The verified index's offer; with a newer version, the registry's
    /// credential to pull its images.
    fn check(&self, installed_version: &str) -> Result<Offer, CloudError> {
        let index = self.index.read(self.store.as_ref())?;
        let today = chrono::Utc::now().date_naive().to_string();
        let mut o = offer(&index, installed_version, &self.installation, &today)?;
        if is_newer(&o.version, installed_version) {
            o.registry = Some(self.registry_of()?);
        }
        Ok(o)
    }

    /// If it cannot be written, it does not matter: the update is done.
    fn report(&self, outcome: &Outcome) {
        self.write_report(Report::of(&self.installation, outcome));
    }

    /// The outcome (`failed`, its detail naming the module, the volume
    /// and the replica's state) under the kind [`REPLICA_REFUSED`].
    fn report_replica_refused(&self, outcome: &Outcome) {
        let mut report = Report::of(&self.installation, outcome);
        report.kind = REPLICA_REFUSED;
        self.write_report(report);
    }

    /// The package of the module at its version in the offer.
    fn download_package(&self, o: &Offer, p: &OfferedPackage) -> Result<PathBuf, String> {
        let version = o
            .modules
            .get(&p.module)
            .map_or(o.version.as_str(), |m| m.version.as_str());
        download(self.store.as_ref(), p, version, &self.packages_dir)
    }

    /// With a credential asked now: the offer's may be hours old.
    fn pull_images(&self, o: &Offer) -> Result<(), String> {
        let auth = self.credential()?;
        pull_all(o, &self.tools, &auth, self.puller.as_ref())
    }

    fn download_agent(&self, a: &updater::engine::OfferedAgent) -> Result<PathBuf, String> {
        super::packages::download_agent(self.store.as_ref(), a, &self.agents_dir)
    }
}

#[cfg(test)]
#[path = "cloud_tests.rs"]
mod tests;
