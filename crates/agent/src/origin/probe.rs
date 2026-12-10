//! Probing a release origin before the installation follows it (decision
//! 0032): the enrolment certificate traded for credentials there, its
//! channel's index read and verified with the key the move announced (or
//! the one pinned), its registry's credential asked of the account the
//! role names, and one report of kind `check` written under the
//! installation's prefix (the role may write there). Nothing of the
//! installation changes; the probe's credentials live only in memory.

use std::rc::Rc;

use chrono::Utc;
use index_model::{Channel, IndexKey, Origin};

use crate::aws::client::{Account, Bucket};
use crate::aws::credentials::{Cached, SigningHelper};
use crate::aws::ecr::{Ecr, RegistryAuth};
use crate::aws::http::Https;
use crate::aws::images::{Docker, ImagePuller};
use crate::aws::index::channel_name;
use crate::aws::reports::{Report, FORMAT};
use crate::config::Config;
use crate::paths::Paths;

/// What the probe found.
#[derive(Debug, Clone)]
pub struct Probed {
    /// The new origin's index: its sequence and how many versions it lists.
    pub sequence: u64,
    pub versions: usize,
    /// Whether it lists the installed version (a module added after the
    /// move takes that version's packages from it).
    pub lists_installed: bool,
    /// The registry the account's credential is for.
    pub registry: String,
    /// The registry's temporary credential (never printed).
    pub auth: RegistryAuth,
    /// The report written there.
    pub report: String,
    /// The helper image as the new origin names it.
    pub helper_image: String,
}

/// The probe of `target` with the installation's certificate and the
/// pinned key at `paths`, for the installed version `installed`.
pub fn probe(paths: &Paths, target: &Origin, installed: &str) -> Result<Probed, String> {
    let config = Config::load(&paths.config_file())?;
    let pem = std::fs::read_to_string(paths.index_key())
        .map_err(|e| format!("the pinned index key {}: {e}", paths.index_key().display()))?;
    let pinned = IndexKey::from_public_key_pem(&pem).map_err(|e| e.to_string())?;
    let helper = SigningHelper {
        helper: config.aws.signing_helper.clone(),
        certificate: paths.certificate(),
        private_key: paths.private_key(),
        trust_anchor_arn: target.trust_anchor_arn.clone(),
        profile_arn: target.profile_arn.clone(),
        role_arn: target.role_arn.clone(),
        region: target.region.clone(),
    };
    let (account, dev) = aws_client::dev::account(
        &target.region,
        Box::new(Cached::new(helper)),
        Box::new(Https::default()),
    )?;
    let mut moved = config.clone();
    moved.aws.region.clone_from(&target.region);
    moved.aws.role_arn.clone_from(&target.role_arn);
    moved.helper_image = super::helper_image_after(&config, target);
    let helper_image = moved.helper_image_in(dev.as_ref());
    probe_in(
        Rc::new(account),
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

/// [`probe`] with the account given (tests give a fake one).
pub fn probe_in(account: Rc<Account>, ask: &Ask<'_>, target: &Origin) -> Result<Probed, String> {
    target.validate()?;
    let key = match &target.index_key {
        Some(pem) => IndexKey::from_public_key_pem(pem)
            .map_err(|e| format!("the announced index key: {e}"))?,
        None => ask.pinned.clone(),
    };
    let bucket = Bucket::new(account.clone(), &target.bucket);
    let name = channel_name(ask.channel);
    let at = format!("index/{name}.json");
    let bytes = bucket
        .get(&at)
        .map_err(|e| format!("the new origin's {at}: {e}"))?;
    let signature = bucket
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

    let auth = Ecr::new(account)
        .authorization()
        .map_err(|e| format!("the new origin's registry: {e}"))?;
    if !auth.host.starts_with(&format!("{}.", target.account())) {
        return Err(format!(
            "the new origin's registry {} is not the account its role names",
            auth.host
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
        .write(&bucket)
        .map_err(|e| format!("a report to the new origin: {e}"))?;
    Ok(Probed {
        sequence: index.sequence,
        versions: index.versions.len(),
        lists_installed,
        registry: auth.host.clone(),
        auth,
        report,
        helper_image: ask.helper_image.clone(),
    })
}

/// The real prober: AWS and Docker.
#[derive(Debug)]
pub struct AwsProber {
    pub paths: Paths,
}

impl super::Prober for AwsProber {
    fn probe(&self, target: &Origin) -> Result<Probed, String> {
        let installed = updater::state::State::load(&self.paths.state_file())?
            .map_or_else(|| "0.0.0".to_string(), |s| s.installed_version);
        probe(&self.paths, target, &installed)
    }

    fn pull_tools(&self, probed: &Probed) -> Result<(), String> {
        Docker::default().pull(&probed.auth, std::slice::from_ref(&probed.helper_image))
    }
}
