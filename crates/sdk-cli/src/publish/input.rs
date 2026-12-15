//! What `publish` is given: one platform version as a TOML file, with each
//! module's package as a local file beside it. Read into the index's own
//! [`PlatformVersion`], with each package's key and SHA-256, so nothing is
//! published that the index would refuse.
//!
//! ```toml
//! version = "1.4.0"
//! upgrade_from = ">=1.3.0, <1.4.0"   # admits nothing below UPGRADE_FROM_FLOOR
//! reversible = true          # default true
//! urgent = false             # default false
//! supported_until = "2027-06-30"   # optional: its last supported day (UTC)
//! notes = "What is new."
//! min_agent = "0.2.0"        # optional: the oldest agent of the channel
//!
//! [rollout]
//! percent = 10
//! pilots = ["inst-0001"]     # installation ids; the index carries their SHA-256
//!
//! [modules.government-data]
//! version = "1.4.0"
//! package = "government-data-1.4.0.tar.gz"   # relative to this file
//! requires = ["lake"]
//!
//! [modules.government-data.images]
//! api = "123456789012.dkr.ecr.us-east-1.amazonaws.com/government-data/core/api@sha256:…"
//!
//! [agent]                    # optional: the update agent it ships (gap 6)
//! version = "0.26.0"
//! [agent.binaries]
//! x86_64 = "government-data-agent-x86_64"     # relative to this file
//! ```
//!
//! Each agent binary goes to `agents/<arch>/<sha256>`: its key names its
//! bytes, so the same binary is kept and another never overwrites one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use index_model::{installation_hash, Agent, Binary, Module, Package, PlatformVersion, Rollout};
use semver::{Comparator, Op, Prerelease, Version, VersionReq};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The oldest installed version a release may be offered to: 1.1.5, the
/// first platform version with the new database names (decision 0088 of
/// the core). An installation made before it is moved by reinstall and
/// restore, never updated in place, so `upgrade_from` may admit no
/// version below it.
pub const UPGRADE_FROM_FLOOR: Version = Version::new(1, 1, 5);

/// The lowest version `c` admits, or `None` when it has no lower bound.
/// `>1.1.4` admits no release below 1.1.5 (nor its pre-releases, which a
/// comparator without one never matches).
fn lowest(c: &Comparator) -> Option<Version> {
    let (minor, patch) = (c.minor.unwrap_or(0), c.patch.unwrap_or(0));
    let at = |major, minor, patch| Version {
        pre: c.pre.clone(),
        ..Version::new(major, minor, patch)
    };
    match c.op {
        Op::Exact | Op::GreaterEq | Op::Tilde | Op::Caret | Op::Wildcard => {
            Some(at(c.major, minor, patch))
        }
        Op::Greater => Some(match (c.minor, c.patch) {
            (None, _) => Version::new(c.major + 1, 0, 0),
            (Some(m), None) => Version::new(c.major, m + 1, 0),
            (Some(_), Some(_)) if c.pre == Prerelease::EMPTY => {
                Version::new(c.major, minor, patch + 1)
            }
            // `>1.1.5-alpha` admits `1.1.5-beta`: its own version is the floor.
            (Some(_), Some(_)) => at(c.major, minor, patch),
        }),
        _ => None,
    }
}

/// Refuses an `upgrade_from` that admits a version below
/// [`UPGRADE_FROM_FLOOR`]: its comparators all hold, so the highest of
/// their lower bounds is its own.
fn check_upgrade_from(req: &VersionReq) -> Result<(), String> {
    let lowest = req.comparators.iter().filter_map(lowest).max();
    match lowest {
        Some(v) if v >= UPGRADE_FROM_FLOOR => Ok(()),
        _ => Err(format!(
            "upgrade_from {req} admits versions below {UPGRADE_FROM_FLOOR}: \
             an installation older than it is not updated in place"
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    version: Version,
    upgrade_from: VersionReq,
    #[serde(default = "yes")]
    reversible: bool,
    #[serde(default)]
    urgent: bool,
    #[serde(default)]
    paused: bool,
    /// Its last supported day, `YYYY-MM-DD` (decision 0029); `qsdk
    /// support` changes it later.
    #[serde(default)]
    supported_until: Option<String>,
    #[serde(default)]
    notes: String,
    /// The oldest agent enrolled in the channel, as a person knows it
    /// (decision 0009, Q11): only warns.
    #[serde(default)]
    min_agent: Option<Version>,
    rollout: InputRollout,
    modules: BTreeMap<String, InputModule>,
    #[serde(default)]
    agent: Option<InputAgent>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputAgent {
    version: Version,
    /// Each architecture's binary, a file relative to the input.
    binaries: BTreeMap<String, PathBuf>,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputRollout {
    percent: u8,
    #[serde(default)]
    pilots: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputModule {
    version: Version,
    package: PathBuf,
    images: BTreeMap<String, String>,
    #[serde(default)]
    provides: Vec<String>,
    #[serde(default)]
    requires: Vec<String>,
}

/// A module's package to upload: its key in the bucket and its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPackage {
    pub module: String,
    pub key: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

/// A platform version to publish, and the packages it names.
#[derive(Debug)]
pub struct Release {
    pub version: PlatformVersion,
    pub packages: Vec<LocalPackage>,
    /// The input's `min_agent`.
    pub min_agent: Option<Version>,
    /// The agent's binaries it ships, one per architecture.
    pub agent_binaries: Vec<LocalPackage>,
}

/// Read the file at `path`; packages are read relative to its directory.
pub fn read(path: &Path) -> Result<Release, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("could not read {}: {e}", path.display()))?;
    parse(&text, path.parent().unwrap_or(Path::new(".")))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The platform version in `text`, its packages read from under `dir`.
pub fn parse(text: &str, dir: &Path) -> Result<Release, String> {
    let input: Input = toml::from_str(text).map_err(|e| e.to_string())?;
    check_upgrade_from(&input.upgrade_from)?;
    if let Some(d) = input
        .supported_until
        .as_deref()
        .filter(|d| !index_model::is_date(d))
    {
        return Err(format!("supported_until {d:?} is not a day (YYYY-MM-DD)"));
    }
    let mut pilots = Vec::with_capacity(input.rollout.pilots.len());
    for id in &input.rollout.pilots {
        agent::config::check_installation(id).map_err(|e| format!("pilot: {e}"))?;
        pilots.push(installation_hash(id));
    }
    let mut modules = BTreeMap::new();
    let mut packages = Vec::new();
    for (name, m) in input.modules {
        if index_model::RESERVED_MODULE_NAMES.contains(&name.as_str()) {
            return Err(format!(
                "module {name:?}: the name is reserved for the agent's helper images"
            ));
        }
        let version = m.version.to_string();
        // A name and version the agent can keep the package under.
        agent::aws::packages::package_path(Path::new("/"), &name, &version)
            .map_err(|e| format!("module {e}"))?;
        let file = dir.join(&m.package);
        let bytes = std::fs::read(&file)
            .map_err(|e| format!("{name}: could not read {}: {e}", file.display()))?;
        let package = Package {
            key: format!("packages/{name}/{version}.tar.gz"),
            sha256: hex::encode(Sha256::digest(&bytes)),
        };
        packages.push(LocalPackage {
            module: name.clone(),
            key: package.key.clone(),
            sha256: package.sha256.clone(),
            bytes,
        });
        let module = Module {
            version: m.version,
            images: m.images,
            package,
            provides: m.provides,
            requires: m.requires,
        };
        modules.insert(name, module);
    }
    let mut agent = None;
    let mut binaries_out = Vec::new();
    if let Some(a) = input.agent {
        let mut binaries = BTreeMap::new();
        for (arch, file) in a.binaries {
            let file = dir.join(&file);
            let bytes = std::fs::read(&file)
                .map_err(|e| format!("agent {arch}: could not read {}: {e}", file.display()))?;
            let sha256 = hex::encode(Sha256::digest(&bytes));
            let key = format!("agents/{arch}/{sha256}");
            binaries_out.push(LocalPackage {
                module: format!("agent ({arch})"),
                key: key.clone(),
                sha256: sha256.clone(),
                bytes,
            });
            binaries.insert(arch, Binary { key, sha256 });
        }
        agent = Some(Agent {
            version: a.version,
            binaries,
        });
    }
    let version = PlatformVersion {
        version: input.version,
        upgrade_from: input.upgrade_from,
        reversible: input.reversible,
        urgent: input.urgent,
        paused: input.paused,
        withdrawn: None,
        supported_until: input.supported_until,
        rollout: Rollout {
            pilots,
            percent: input.rollout.percent,
        },
        modules,
        notes: input.notes,
        agent,
    };
    Ok(Release {
        version,
        packages,
        min_agent: input.min_agent,
        agent_binaries: binaries_out,
    })
}
