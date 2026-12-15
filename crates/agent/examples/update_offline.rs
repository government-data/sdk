//! Development only, for `tools/verify/module.sh`: one module's new package
//! applied by the update engine as `government-data-agent update` does (decision
//! 0003: drain, back up, put the package and the version, provision, start,
//! check, recover), with the installation's real Docker Compose, package
//! files, PostgreSQL and government-data's `updater/v1`, and the signed index
//! replaced by a local package and its local images (no AWS). Never shipped:
//! the agent takes a version only from the signed index.
//!
//! ```text
//! update_offline --root DIR --api URL [--connect IP:PORT] --helper IMAGE \
//!     VERSION PACKAGE.tar.gz IMAGE=REF...
//! ```
//!
//! The offer is the platform `VERSION` with every installed module at its
//! installed version, but the package's module at the package's version and
//! with the given images; only that module's package is offered, so the
//! others keep their files. The engine runs as a person asks it (`Who::
//! Person`: now, whatever the policy) until it has nothing left to do; it
//! prints how the attempt ended and exits non-zero unless it updated.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use agent::api::UpdaterApi;
use agent::compose::DockerCompose;
use agent::config::ApiSettings;
use agent::host::{Adapters, AgentHost, Cloud, SystemClock};
use agent::modules::adapters::package_manifest;
use agent::modules::provisioner::Provisioner;
use agent::package_files::PackageFiles;
use agent::paths::Paths;
use agent::postgres::Postgres;
use updater::engine::{advance, CloudError, Host, Offer, OfferedPackage, Who};
use updater::state::{Module, Outcome, OutcomeKind, State};

/// The local package as the index's only package of a new version.
struct LocalCloud {
    paths: Paths,
    version: String,
    package: PathBuf,
    images: Vec<(String, String)>,
}

impl Cloud for LocalCloud {
    fn check(&self, _installed: &str) -> Result<Offer, CloudError> {
        let scratch = self.paths.data_dir().join("updater/module-check");
        let manifest = package_manifest(&self.package, &scratch)
            .map_err(CloudError::Rejected)?
            .ok_or_else(|| CloudError::Rejected("the package has no module.yaml".into()))?;
        let mut modules = DockerCompose::new(&self.paths)
            .installed()
            .map_err(CloudError::Rejected)?
            .modules;
        let module = Module {
            version: manifest.version.to_string(),
            images: self.images.iter().cloned().collect(),
        };
        modules.insert(manifest.name.clone(), module);
        Ok(Offer {
            version: self.version.clone(),
            modules,
            packages: vec![OfferedPackage {
                module: manifest.name.clone(),
                key: self.package.display().to_string(),
                sha256: String::new(),
                provides: manifest
                    .provides
                    .capabilities
                    .iter()
                    .map(|c| c.name.clone())
                    .collect(),
                requires: manifest
                    .requires
                    .capabilities
                    .iter()
                    .map(|c| c.name.clone())
                    .collect(),
            }],
            notes: String::new(),
            registry: None,
            agent: None,
            urgent: false,
            support: None,
        })
    }
    /// No AWS: nothing is reported.
    fn report(&self, _outcome: &Outcome) {}
    fn report_replica_refused(&self, _outcome: &Outcome) {}
    fn download_package(&self, _o: &Offer, _p: &OfferedPackage) -> Result<PathBuf, String> {
        Ok(self.package.clone())
    }
    /// The images are already in the local Docker.
    fn pull_images(&self, _o: &Offer) -> Result<(), String> {
        Ok(())
    }
}

struct Args {
    root: PathBuf,
    api: ApiSettings,
    helper: String,
    version: String,
    package: PathBuf,
    images: Vec<(String, String)>,
}

fn parse(args: &[String]) -> Option<Args> {
    let [f1, root, f2, url, rest @ ..] = args else {
        return None;
    };
    (f1 == "--root" && f2 == "--api").then_some(())?;
    let mut api = ApiSettings {
        url: url.clone(),
        connect: None,
    };
    let mut rest = rest;
    if let [flag, addr, more @ ..] = rest {
        if flag == "--connect" {
            api.connect = Some(addr.parse().ok()?);
            rest = more;
        }
    }
    let [flag, helper, version, package, images @ ..] = rest else {
        return None;
    };
    (flag == "--helper" && !images.is_empty()).then_some(())?;
    let images = images
        .iter()
        .map(|i| {
            i.split_once('=')
                .map(|(n, r)| (n.to_string(), r.to_string()))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Args {
        root: PathBuf::from(root),
        api,
        helper: helper.clone(),
        version: version.clone(),
        package: PathBuf::from(package),
        images,
    })
}

fn host(a: &Args, paths: &Paths) -> Result<AgentHost, String> {
    let api = || UpdaterApi::from_settings(&a.api, paths);
    let adapters = Adapters {
        cloud: Box::new(LocalCloud {
            paths: paths.clone(),
            version: a.version.clone(),
            package: a.package.clone(),
            images: a.images.clone(),
        }),
        compose: Box::new(DockerCompose::new(paths)),
        database: Box::new(Postgres::new(paths, &a.helper)),
        packages: Box::new(PackageFiles::new(paths)),
        api: Box::new(api()?),
        provision: Box::new(Provisioner::new(paths, Some(api()?), &a.helper)),
        clock: Box::new(SystemClock),
    };
    Ok(AgentHost::new(adapters, paths.state_file()))
}

fn run(a: &Args) -> Result<Option<Outcome>, String> {
    let paths = Paths::under(&a.root);
    let host = host(a, &paths)?;
    host.tell_modules();
    let state_file: &Path = &paths.state_file();
    let mut state = match State::load(state_file)? {
        Some(s) => s,
        None => State::new(&host.installed()?.version),
    };
    advance(&host, &mut state, Who::Person)?;
    Ok(state.last.clone())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(a) = parse(&args) else {
        eprintln!(
            "usage: update_offline --root DIR --api URL [--connect IP:PORT] --helper IMAGE \
             VERSION PACKAGE.tar.gz IMAGE=REF..."
        );
        return ExitCode::from(2);
    };
    match run(&a) {
        Ok(Some(o)) if o.kind == OutcomeKind::Updated => {
            println!("updated: {} ({})", o.version, o.detail);
            ExitCode::SUCCESS
        }
        Ok(Some(o)) => {
            eprintln!("{:?}: {} ({})", o.kind, o.version, o.detail);
            ExitCode::FAILURE
        }
        Ok(None) => {
            eprintln!("no attempt ended");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
