//! Each master module's `hosts.yml` (decision 0013, amendment of
//! 2026-11-30): a Compose override beside the module's `.env`, with an
//! `extra_hosts` entry `<name>:<address>` for every name of every other
//! live machine the core lists (`GET /updater/v1/machines`), on each of the
//! module's services that runs on the master and has its own network
//! namespace (not one with `network_mode`): Docker's DNS does not read the
//! host's `/etc/hosts`, so a module reaches the lake machine
//! (`QD_LAKE_GATE`) or a worker by name only through it. The same file
//! `qd-node` writes for a role's modules from its registry answer. The
//! master itself is not listed: its modules map its names themselves.
//!
//! [`crate::compose::command`] adds it after `compose.yml` when it [`fits`],
//! so every container Compose creates takes it. The agent writes it before
//! each round and, rather than recreating the running containers (a machine
//! joining or retired recreated every stack of the master, Trino's
//! coordinator included: load test 2026-12-09, finding 7), writes the same
//! names into each running container's own hosts file in place
//! ([`patched`], [`crate::compose::DockerCompose::sync_hosts`]): Docker
//! keeps that file outside the container and bind-mounts it at
//! `/etc/hosts`, which every resolver reads at each lookup. A container
//! Docker starts again rebuilds that file from what it was created with;
//! the next round writes the names again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The file, in `<install>/<module>/`.
pub const FILE: &str = "hosts.yml";

/// Another live machine: its certificate's names and its address.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Host {
    pub names: Vec<String>,
    pub address: String,
}

#[derive(Deserialize)]
struct ComposeFile {
    #[serde(default)]
    services: BTreeMap<String, Service>,
}

#[derive(Deserialize)]
struct Service {
    #[serde(default)]
    network_mode: Option<String>,
    /// A list of names, or a map of name to `{condition, restart}`.
    #[serde(default)]
    depends_on: Option<serde_json::Value>,
}

impl Service {
    /// Whether it must come up again whenever `of` is recreated: it shares
    /// `of`'s network namespace, or depends on it with `restart: true`.
    fn follows(&self, of: &str) -> bool {
        let shares = self
            .network_mode
            .as_deref()
            .and_then(|m| m.strip_prefix("service:"))
            == Some(of);
        let restarts = self
            .depends_on
            .as_ref()
            .and_then(|d| d.get(of))
            .and_then(|d| d.get("restart"))
            .and_then(serde_json::Value::as_bool)
            == Some(true);
        shares || restarts
    }
}

/// Where `module`'s file goes.
pub fn path(install: &Path, module: &str) -> PathBuf {
    install.join(module).join(FILE)
}

/// Each name of each machine with its address, `(name, address)`, names
/// lower-cased; a name or address that cannot be written is left out.
pub fn entries(hosts: &[Host]) -> Vec<(String, String)> {
    hosts
        .iter()
        .filter(|h| h.address.parse::<std::net::Ipv4Addr>().is_ok())
        .flat_map(|h| {
            h.names
                .iter()
                .filter(|n| is_dns_name(n))
                .map(move |n| (n.to_ascii_lowercase(), h.address.clone()))
        })
        .collect()
}

/// The services of `compose` that `runs` keeps and that have their own
/// network namespace: those that get the names.
pub fn services(compose: &str, runs: &dyn Fn(&str) -> bool) -> Result<Vec<String>, String> {
    let file: ComposeFile =
        serde_saphyr::from_str(compose).map_err(|e| format!("compose.yml: {e}"))?;
    Ok(file
        .services
        .into_iter()
        .filter(|(name, s)| s.network_mode.is_none() && runs(name))
        .map(|(name, _)| name)
        .collect())
}

/// The services of `compose` that must come up in the same `up` as one of
/// `services`: those sharing its network namespace (`network_mode:
/// service:<it>`) or depending on it with `restart: true` (Trino's
/// `lake-proxy`, load test finding 11: brought up alone, Trino's service
/// leaves its proxy stopped on a namespace that is gone).
pub fn sharing(compose: &str, services: &[&str]) -> Result<Vec<String>, String> {
    let file: ComposeFile =
        serde_saphyr::from_str(compose).map_err(|e| format!("compose.yml: {e}"))?;
    Ok(file
        .services
        .into_iter()
        .filter(|(name, s)| {
            !services.contains(&name.as_str()) && services.iter().any(|of| s.follows(of))
        })
        .map(|(name, _)| name)
        .collect())
}

/// The override's text for the services of `compose` that `runs` keeps; a
/// name or address that cannot be written is left out.
pub fn override_text(
    compose: &str,
    runs: &dyn Fn(&str) -> bool,
    hosts: &[Host],
) -> Result<String, String> {
    let entries: Vec<String> = entries(hosts)
        .into_iter()
        .map(|(n, a)| format!("{n}:{a}"))
        .collect();
    let mut text = String::from("services:\n");
    let mut any = false;
    for name in services(compose, runs)? {
        any = true;
        text.push_str(&format!("  {name}:\n    extra_hosts:"));
        if entries.is_empty() {
            text.push_str(" []\n");
        } else {
            text.push('\n');
            for e in &entries {
                text.push_str(&format!("      - \"{e}\"\n"));
            }
        }
    }
    if !any {
        text = "services: {}\n".into();
    }
    Ok(text)
}

/// Whether `module`'s file is there and names only services of its
/// current `compose.yml`: a file left from a version that had other
/// services is not used (Compose refuses a service with no image) until
/// the next round writes it again.
pub fn fits(install: &Path, module: &str) -> bool {
    let services = |path: PathBuf| -> Option<Vec<String>> {
        let text = std::fs::read_to_string(path).ok()?;
        let file: ComposeFile = serde_saphyr::from_str(&text).ok()?;
        Some(file.services.into_keys().collect())
    };
    let compose = install.join(module).join("current/compose.yml");
    match (services(path(install, module)), services(compose)) {
        (Some(ours), Some(all)) => ours.iter().all(|s| all.contains(s)),
        _ => false,
    }
}

/// Writes `text` as `module`'s file when it differs: whether it changed.
pub fn write(install: &Path, module: &str, text: &str) -> Result<bool, String> {
    let path = path(install, module);
    if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    let partial = path.with_extension("yml.partial");
    std::fs::write(&partial, text)
        .and_then(|()| std::fs::rename(&partial, &path))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

/// The names an override's text gives (any service), lower-cased; none
/// when it cannot be read.
pub fn names_in(text: &str) -> BTreeSet<String> {
    #[derive(Deserialize)]
    struct File {
        #[serde(default)]
        services: Option<BTreeMap<String, Hosts>>,
    }
    #[derive(Deserialize)]
    struct Hosts {
        #[serde(default)]
        extra_hosts: Vec<String>,
    }
    let Ok(file) = serde_saphyr::from_str::<File>(text) else {
        return BTreeSet::new();
    };
    file.services
        .unwrap_or_default()
        .values()
        .flat_map(|s| s.extra_hosts.iter())
        .filter_map(|e| e.split_once(':').map(|(n, _)| n.to_ascii_lowercase()))
        .collect()
}

/// Every `name:address` an override's text gives (any service; the agent
/// writes the same list on each), lower-cased; none when it cannot be read.
pub fn pairs_in(text: &str) -> BTreeSet<String> {
    #[derive(Deserialize)]
    struct File {
        #[serde(default)]
        services: Option<BTreeMap<String, Hosts>>,
    }
    #[derive(Deserialize)]
    struct Hosts {
        #[serde(default)]
        extra_hosts: Vec<String>,
    }
    let Ok(file) = serde_saphyr::from_str::<File>(text) else {
        return BTreeSet::new();
    };
    file.services
        .unwrap_or_default()
        .values()
        .flat_map(|s| s.extra_hosts.iter())
        .map(|e| pair(e))
        .collect()
}

/// One extra host as `name:address`, lower-cased: Docker keeps what it was
/// given, `name:address` or `name=address`.
pub fn pair(entry: &str) -> String {
    entry.trim().replacen('=', ":", 1).to_ascii_lowercase()
}

/// The first and last lines of the names the agent writes into a
/// container's hosts file.
pub const BEGIN: &str = "# Government Data: the other machines (government-data-agent)";
pub const END: &str = "# Government Data: end of the other machines";

/// A container's hosts file `current` with `entries` as the names of the
/// other machines: every line naming one of `managed` (the names wanted
/// and those written before) and the block written earlier are taken out,
/// then the block of `entries` added at the end (`managed` need not hold
/// the names of `entries` nor of that earlier block). Docker's own lines
/// (localhost, the container's address, the compose file's own
/// `extra_hosts`) stay. `None` when `current` already resolves every name
/// of `managed` as `entries` say (and no other): nothing to write.
pub fn patched(
    current: &str,
    entries: &[(String, String)],
    managed: &BTreeSet<String>,
) -> Option<String> {
    let names = |line: &str| -> Vec<String> {
        let line = line.split('#').next().unwrap_or_default();
        line.split_whitespace()
            .skip(1)
            .map(str::to_ascii_lowercase)
            .collect()
    };
    // The names of the block written earlier are managed too, and those
    // wanted.
    let mut managed = managed.clone();
    let mut inside = false;
    for line in current.lines() {
        if line == BEGIN {
            inside = true;
        } else if line == END {
            inside = false;
        } else if inside {
            managed.extend(names(line));
        }
    }
    managed.extend(entries.iter().map(|(n, _)| n.clone()));
    // What the file resolves now: the first line naming each name.
    let mut now: BTreeMap<String, String> = BTreeMap::new();
    for line in current.lines() {
        let Some(address) = line
            .split('#')
            .next()
            .and_then(|l| l.split_whitespace().next())
        else {
            continue;
        };
        for n in names(line) {
            if managed.contains(&n) {
                now.entry(n).or_insert_with(|| address.to_string());
            }
        }
    }
    let wanted: BTreeMap<String, String> = entries.iter().cloned().collect();
    if now == wanted {
        return None;
    }
    let mut out = String::new();
    let mut inside = false;
    for line in current.lines() {
        if line == BEGIN {
            inside = true;
            continue;
        }
        if inside {
            inside = line != END;
            continue;
        }
        if names(line).iter().any(|n| managed.contains(n)) {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if !entries.is_empty() {
        out.push_str(BEGIN);
        out.push('\n');
        for (name, address) in entries {
            out.push_str(&format!("{address}\t{name}\n"));
        }
        out.push_str(END);
        out.push('\n');
    }
    Some(out)
}

fn is_dns_name(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|l| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

#[cfg(test)]
#[path = "module_hosts_tests.rs"]
mod tests;
