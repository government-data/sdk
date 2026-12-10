//! Probing a release origin before the installation follows it (decisions
//! 0032 and 0033): its store reached as the origin says (the enrolment
//! certificate traded at AWS or presented to an HTTPS server, an access
//! key, or nothing), its channel's index read and verified with the key the
//! move announced (or the one pinned), its registry's credential asked
//! (ECR's must be the account the role names), and one report of kind
//! `check` written under the installation's prefix when the store takes
//! reports. Nothing of the installation changes; the probe's credentials
//! live only in memory.

use chrono::Utc;
use index_model::{Channel, IndexKey, ReleaseOrigin};

use crate::aws::images::{Docker, ImagePuller};
use crate::aws::index::channel_name;
use crate::aws::reports::{Report, FORMAT};
use crate::config::Config;
use crate::paths::Paths;
use crate::source::images::{ImageSource, PullCredential};
use crate::source::secrets::Secrets;
use crate::source::store::OriginStore;

/// What the probe found.
#[derive(Debug, Clone)]
pub struct Probed {
    /// The new origin's index: its sequence and how many versions it lists.
    pub sequence: u64,
    pub versions: usize,
    /// Whether it lists the installed version (a module added after the
    /// move takes that version's packages from it).
    pub lists_installed: bool,
    /// The registry the credential is for (`host[:port][/path]`).
    pub registry: String,
    /// `ecr`, `basic`, `mtls` or `none`.
    pub registry_kind: &'static str,
    /// The registry's credential (never printed).
    pub auth: PullCredential,
    /// The report written there; none when the store takes none.
    pub report: Option<String>,
    /// The helper image as the new origin names it.
    pub helper_image: String,
}

/// The probe of `target` with the installation's certificate, the pinned
/// key and secrets at `paths` (and those `given`), for the installed
/// version `installed`.
pub fn probe(
    paths: &Paths,
    target: &ReleaseOrigin,
    installed: &str,
    given: &super::Given,
) -> Result<Probed, String> {
    target.validate()?;
    let config = Config::load(&paths.config_file())?;
    let pem = std::fs::read_to_string(paths.index_key())
        .map_err(|e| format!("the pinned index key {}: {e}", paths.index_key().display()))?;
    let pinned = IndexKey::from_public_key_pem(&pem).map_err(|e| e.to_string())?;
    let settings = super::settings_for(&config, target, given.ca_file.as_ref());
    let secrets = Secrets::load(paths)?.over(given.secrets.clone());
    let opened = crate::source::open(&settings, paths, &secrets)?;
    let mut moved = config.clone();
    moved.helper_image = super::helper_image_after(&config, target);
    moved.origin = settings;
    let helper_image = moved.helper_image_in(opened.dev.as_ref());
    probe_in(
        opened.store.as_ref(),
        opened.images.as_ref(),
        &Ask {
            channel: config.channel,
            installation: &config.installation,
            installed,
            pinned: &pinned,
            helper_image,
        },
        target,
    )
}

/// What the probe asks for.
#[derive(Debug)]
pub struct Ask<'a> {
    pub channel: Channel,
    pub installation: &'a str,
    pub installed: &'a str,
    pub pinned: &'a IndexKey,
    pub helper_image: String,
}

/// [`probe`] with the store and the registry given (tests give fakes or
/// local servers).
pub fn probe_in(
    store: &dyn OriginStore,
    images: &dyn ImageSource,
    ask: &Ask<'_>,
    target: &ReleaseOrigin,
) -> Result<Probed, String> {
    target.validate()?;
    let key = match &target.index_key {
        Some(pem) => IndexKey::from_public_key_pem(pem)
            .map_err(|e| format!("the announced index key: {e}"))?,
        None => ask.pinned.clone(),
    };
    let name = channel_name(ask.channel);
    let at = format!("index/{name}.json");
    let bytes = store
        .get(&at)
        .map_err(|e| format!("the new origin's {at}: {e}"))?;
    let signature = store
        .get(&format!("{at}.sig"))
        .map_err(|e| format!("the new origin's {at}.sig: {e}"))?;
    let signature = String::from_utf8(signature).map_err(|_| format!("{at}.sig is not text"))?;
    let index = index_model::verify(&bytes, &signature, &key).map_err(|e| {
        format!(
            "the new origin's {at} does not verify with the {} key: {e}",
            if target.index_key.is_some() {
                "announced"
            } else {
                "pinned"
            }
        )
    })?;
    if index.channel != ask.channel {
        return Err(format!("the new origin's {at} is another channel's"));
    }
    let lists_installed = semver::Version::parse(ask.installed.trim_start_matches('v'))
        .is_ok_and(|v| index.versions.iter().any(|p| p.version == v));

    let auth = images
        .credential()
        .map_err(|e| format!("the new origin's registry: {e}"))?;
    if images.kind() == "ecr" && !auth.registry.starts_with(&format!("{}.", target.account())) {
        return Err(format!(
            "the new origin's registry {} is not the account its role names",
            auth.registry
        ));
    }
    let detail = format!("origin probe {}", target.fingerprint());
    let report = Report {
        format: FORMAT,
        installation: ask.installation,
        channel: Some(name),
        agent: env!("CARGO_PKG_VERSION"),
        kind: "check",
        version: ask.installed,
        from: ask.installed,
        at: Utc::now(),
        detail: &detail,
        module: None,
    };
    let report = report
        .write(store)
        .map_err(|e| format!("a report to the new origin: {e}"))?;
    Ok(Probed {
        sequence: index.sequence,
        versions: index.versions.len(),
        lists_installed,
        registry: auth.registry.clone(),
        registry_kind: images.kind(),
        auth,
        report,
        helper_image: ask.helper_image.clone(),
    })
}

/// The real prober: the origin's providers and Docker.
#[derive(Debug)]
pub struct OriginProber {
    pub paths: Paths,
    /// What a person gave with `qd origin check|set`.
    pub given: super::Given,
}

/// Its name before decision 0033.
pub type AwsProber = OriginProber;

impl super::Prober for OriginProber {
    fn probe(&self, target: &ReleaseOrigin) -> Result<Probed, String> {
        let installed = updater::state::State::load(&self.paths.state_file())?
            .map_or_else(|| "0.0.0".to_string(), |s| s.installed_version);
        probe(&self.paths, target, &installed, &self.given)
    }

    fn pull_tools(&self, probed: &Probed) -> Result<(), String> {
        Docker::default().pull(&probed.auth, std::slice::from_ref(&probed.helper_image))
    }
}
