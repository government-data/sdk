//! The installation's lake as the backups' target, made by the agent
//! (decision 0034, point 1): once a lake machine is approved, the core
//! asks the lake's adapter for the store `backups` of the module `core`
//! (`PUT /updater/v1/modules/core/lake-stores`, decision 0019): a bucket
//! of its own, `qd-store-core-backups`, versioned, its noncurrent versions
//! expiring after a day, and one user limited to it whose keys the agent
//! made. The agent then writes `/etc/government-data/offsite/lake.toml`
//! (`0600`): that bucket, path style at the lake machine's name, the
//! machine's address to connect to (its name is no DNS name), and the
//! agent's own folder for the internal entry point (`tls_dir`): the lake's
//! gate requires a client certificate of the installation's CA and
//! checks the lake's own against that CA.
//!
//! No person sets anything: `qd backup remote set` stays for a target
//! outside the installation that the entity adds. The keys stay in that
//! file and in the recovery kit (`qd backup kit`); none is logged.
//!
//! Asked again (the store made again with the same keys: nothing changes)
//! once a day, or an hour after a failed copy, or when the lake's machine
//! or address changed; the kit's copy of the TLS files (a server restored
//! from a kit) is replaced by the agent's own as soon as the core answers,
//! and then the bucket user's secret is made anew (sdk decision 0034,
//! amendment of 2026-12-10): the kit that restored the server carries the
//! old one, and must not reach the copies any more (`qd doctor` asks for a
//! new kit).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};

use super::{lake_file, write_secret, State, Target, Which};
use crate::module_secrets::Secret;
use crate::modules::lake::StoreKeys;
use crate::paths::Paths;

/// The module and the store name the core makes the bucket of.
pub const MODULE: &str = "core";
pub const STORE: &str = "backups";
/// The bucket that makes: the gate lets it through without the core
/// (rustfs `compose/lake-gate.sh`).
pub const BUCKET: &str = "qd-store-core-backups";

/// When the core is asked again.
fn due(
    target: Option<&Target>,
    state: &State,
    tls_dir: &std::path::Path,
    now: DateTime<Utc>,
) -> bool {
    let Some(t) = target else { return true };
    if t.tls_dir.as_deref() != Some(tls_dir) {
        return true;
    }
    let Some(at) = state.refreshed else {
        return true;
    };
    let age = now - at;
    age > chrono::Duration::hours(24)
        || (state.failed.is_some() && age > chrono::Duration::hours(1))
}

/// `bytes` random bytes, base64url, as the agent makes a store's keys.
fn random(bytes: usize) -> String {
    use base64::Engine;
    use rand_core::RngCore;
    let mut buf = vec![0u8; bytes];
    rand_core::OsRng.fill_bytes(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

/// The bucket user's keys to give: the target's own, a new secret for the
/// same user when the target is the recovery kit's (`kit_tls`: a server
/// restored from it), new ones without a target of this bucket.
fn keys(old: Option<&Target>, kit_tls: &std::path::Path) -> (String, String) {
    match old {
        Some(t) if t.bucket == BUCKET && t.tls_dir.as_deref() == Some(kit_tls) => {
            tracing::info!("restored from a recovery kit: the backups' lake secret is made anew");
            (t.access_key_id.clone(), random(32))
        }
        Some(t) if t.bucket == BUCKET => (t.access_key_id.clone(), t.secret_access_key.clone()),
        _ => (random(16), random(32)),
    }
}

/// What the core says of the lake: its machine's name, port and address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lake {
    pub name: String,
    pub port: u16,
    pub address: String,
}

/// The lake's target as the agent writes it, keeping the keys and the
/// retention of `old`.
pub fn target(
    lake: &Lake,
    bucket: &str,
    old: Option<&Target>,
    keys: (&str, &str),
    tls_dir: &std::path::Path,
) -> Target {
    let mut t = old
        .cloned()
        .unwrap_or_else(|| Target::new(bucket, keys.0, keys.1));
    t.bucket = bucket.into();
    t.access_key_id = keys.0.into();
    t.secret_access_key = keys.1.into();
    t.endpoint = Some(if lake.port == 443 {
        format!("https://{}", lake.name)
    } else {
        format!("https://{}:{}", lake.name, lake.port)
    });
    let address = if lake.address.contains(':') {
        format!("[{}]", lake.address)
    } else {
        lake.address.clone()
    };
    t.connect = Some(format!("{address}:{}", lake.port));
    t.tls_dir = Some(tls_dir.to_path_buf());
    t
}

/// The lake's values and its machine's address, none before a lake
/// machine is approved (or from a core without them).
fn ask_lake(api: &crate::api::UpdaterApi) -> Result<Option<Lake>, String> {
    let features = crate::host_ports::Api::features(api)?;
    if !features.has(crate::installed_module::Features::LAKE_VALUES)
        || !features.has(crate::installed_module::Features::LAKE_STORES)
        || !features.has(crate::installed_module::Features::MACHINE_HOSTS)
    {
        return Ok(None);
    }
    let Some(values) = api.lake_values()? else {
        return Ok(None);
    };
    let name = values
        .get("QD_LAKE_NAME")
        .filter(|n| !n.is_empty())
        .ok_or("the core names no lake machine (QD_LAKE_NAME)")?
        .clone();
    let port = values
        .get("QD_LAKE_GATE")
        .and_then(|g| g.rsplit_once(':'))
        .and_then(|(_, p)| p.parse().ok())
        .unwrap_or(443);
    let address = api
        .machines()?
        .into_iter()
        .find(|m| m.names.iter().any(|n| n.eq_ignore_ascii_case(&name)))
        .map(|m| m.address)
        .ok_or_else(|| format!("the core lists no address for the lake machine {name}"))?;
    Ok(Some(Lake {
        name,
        port,
        address,
    }))
}

/// The lake's target asked of the core and written; `Ok(None)` when there
/// is no lake yet.
fn ensure(paths: &Paths, old: Option<&Target>) -> Result<Option<(Target, bool)>, String> {
    let config = crate::config::Config::load(&paths.config_file())?;
    let settings = config
        .api
        .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
    let api = crate::api::UpdaterApi::from_settings(&settings, paths)?;
    let Some(lake) = ask_lake(&api)? else {
        return Ok(None);
    };
    let (id, secret) = keys(old, &super::kit::tls_dir(paths));
    let mut stores = BTreeMap::new();
    stores.insert(
        STORE.to_string(),
        StoreKeys {
            access_key: Secret::new(id.clone()),
            secret_key: Secret::new(secret.clone()),
        },
    );
    let answers = api.put_lake_stores(MODULE, &stores)?;
    let answer = answers
        .iter()
        .find(|a| a.name == STORE)
        .ok_or("the core did not answer the store backups")?;
    if answer.state == "failed" {
        return Err(format!(
            "the lake did not make the backups' store: {}",
            answer.detail.as_deref().unwrap_or("no detail")
        ));
    }
    let tls_dir = tls_dir(paths);
    let new = target(&lake, &answer.bucket, old, (&id, &secret), &tls_dir);
    new.check()?;
    let changed = old != Some(&new);
    if changed {
        write_secret(&lake_file(paths), new.to_toml().as_bytes())?;
    }
    Ok(Some((new, changed)))
}

/// The target with its `connect` moved to where `hosts` (the core's
/// machines answer, which the agent writes as the modules' `hosts.yml`)
/// puts the endpoint's name: the lake's stable name `qd-lake` follows the
/// machine holding the lake, or the lake's own address once one is set
/// (core decision 0109). `None` when it already connects there, or the
/// hosts do not name it.
pub fn followed(t: &Target, hosts: &[crate::module_hosts::Host]) -> Option<Target> {
    let endpoint = t.endpoint.as_deref()?;
    let rest = endpoint.strip_prefix("https://")?;
    let (name, port) = match rest.rsplit_once(':') {
        Some((n, p)) if !n.contains(']') || n.ends_with(']') => (n, p.parse::<u16>().ok()?),
        _ => (rest, 443),
    };
    let address = hosts
        .iter()
        .find(|h| h.names.iter().any(|n| n.eq_ignore_ascii_case(name)))?
        .address
        .clone();
    let address = if address.contains(':') {
        format!("[{address}]")
    } else {
        address
    };
    let connect = format!("{address}:{port}");
    if t.connect.as_deref() == Some(connect.as_str()) {
        return None;
    }
    let mut new = t.clone();
    new.connect = Some(connect);
    Some(new)
}

/// [`followed`] on the lake's target file, written again when it moved:
/// the backups reach the lake where it is now (a switch to the replica,
/// the lake's address set), and a recovery kit written after names it.
pub fn follow(paths: &Paths, hosts: &[crate::module_hosts::Host]) {
    let file = lake_file(paths);
    let Ok(Some(old)) = Target::load_file(&file) else {
        return;
    };
    let Some(new) = followed(&old, hosts) else {
        return;
    };
    match write_secret(&file, new.to_toml().as_bytes()) {
        Ok(()) => tracing::info!(
            from = old.connect.as_deref().unwrap_or("-"),
            to = new.connect.as_deref().unwrap_or("-"),
            "the backups follow the lake to its address"
        ),
        Err(err) => tracing::warn!("the lake's backups target did not follow the lake: {err}"),
    }
}

/// The agent's own TLS files' folder (`/etc/government-data/internal`).
pub fn tls_dir(paths: &Paths) -> std::path::PathBuf {
    paths
        .internal_ca()
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| paths.config_dir().join("internal"))
}

/// The lake's target made or checked when due; a failure is logged at
/// debug (no lake yet, the core not answering: the next round asks again).
pub fn refresh(paths: &Paths) {
    let old = match Target::load_file(&lake_file(paths)) {
        Ok(t) => t,
        Err(err) => {
            tracing::warn!("the lake's backups target does not read, it is asked again: {err}");
            None
        }
    };
    let mut state = State::load_for(paths, Which::Lake);
    let now = Utc::now();
    if !due(old.as_ref(), &state, &tls_dir(paths), now) {
        return;
    }
    // Without the agent's own certificate (a new server, before its
    // install) the core cannot be asked.
    if !paths.internal_certificate().is_file() {
        return;
    }
    match ensure(paths, old.as_ref()) {
        Ok(Some((t, changed))) => {
            if changed {
                // A server restored from a kit: its copy of the TLS files
                // is no longer used.
                let kit = super::kit::tls_dir(paths);
                if kit.exists() && t.tls_dir.as_deref() != Some(kit.as_path()) {
                    let _ = std::fs::remove_dir_all(&kit);
                }
                tracing::info!(
                    to = %t.describe(),
                    connect = t.connect.as_deref().unwrap_or("-"),
                    "the backups go to the installation's lake"
                );
            }
            state.refreshed = Some(now);
            if let Err(err) = state.save_for(paths, Which::Lake) {
                tracing::warn!("the lake's backups state: {err}");
            }
        }
        Ok(None) => tracing::debug!("no lake machine approved yet: no backups' store"),
        Err(err) => tracing::warn!("the lake's backups store was not made: {err}"),
    }
}

/// Whether the lake's writes pause now (core decision 0110: the move's
/// last moment, a pool leaving): the copies into the lake wait for the next
/// round. Not known (no core, an older one): they go on.
pub fn writes_paused(paths: &Paths) -> bool {
    let asked = crate::config::Config::load(&paths.config_file()).and_then(|config| {
        let settings = config
            .api
            .ok_or_else(|| format!("{}: no [api] url", paths.config_file().display()))?;
        let api = crate::api::UpdaterApi::from_settings(&settings, paths)?;
        api.lake_drbd()
    });
    matches!(asked, Ok(Some(a)) if a.pools.writes_paused())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lake() -> Lake {
        Lake {
            name: "lake-1".into(),
            port: 443,
            address: "10.80.0.11".into(),
        }
    }

    #[test]
    fn the_target_follows_the_lake_s_stable_name_to_its_address() {
        let host = |names: &[&str], address: &str| crate::module_hosts::Host {
            names: names.iter().map(|n| n.to_string()).collect(),
            address: address.into(),
        };
        let mut t = Target::new(BUCKET, "id", "secret");
        t.endpoint = Some("https://qd-lake".into());
        t.connect = Some("10.80.0.11:443".into());
        let hosts = vec![
            host(&["lake-1", "admin.lake-1"], "10.80.0.11"),
            host(&["qd-lake", "admin.qd-lake"], "10.80.0.20"),
        ];
        let moved = followed(&t, &hosts).unwrap();
        assert_eq!(moved.connect.as_deref(), Some("10.80.0.20:443"));
        assert_eq!(
            (moved.bucket.as_str(), moved.secret_access_key.as_str()),
            (BUCKET, "secret")
        );
        assert!(followed(&moved, &hosts).is_none(), "already there");
        // Another port, an IPv6 address.
        t.endpoint = Some("https://qd-lake:8443".into());
        let v6 = vec![host(&["qd-lake"], "fd00::20")];
        assert_eq!(
            followed(&t, &v6).unwrap().connect.as_deref(),
            Some("[fd00::20]:8443")
        );
        // Not named: left alone; no endpoint: left alone.
        assert!(followed(&t, &hosts[..1]).is_none());
        t.endpoint = None;
        assert!(followed(&t, &hosts).is_none());
    }

    #[test]
    fn the_target_is_the_bucket_at_the_machines_name_reached_at_its_address() {
        let dir = std::path::Path::new("/etc/government-data/internal");
        let t = target(&lake(), BUCKET, None, ("id", "secret-key-x"), dir);
        assert_eq!(t.endpoint.as_deref(), Some("https://lake-1"));
        assert_eq!(t.connect.as_deref(), Some("10.80.0.11:443"));
        assert_eq!(t.tls_dir.as_deref(), Some(dir));
        assert_eq!((t.keep, t.keep_days, t.every_hours), (14, 30, 24));
        t.check().unwrap();
        let back = Target::parse(&t.to_toml()).unwrap();
        assert_eq!(back, t);
        assert!(!format!("{t:?}").contains("secret-key-x"));
        // Another port and an IPv6 address; the retention kept.
        let mut old = t.clone();
        old.keep = 3;
        let l = Lake {
            port: 8443,
            address: "fd00::11".into(),
            ..lake()
        };
        let t = target(&l, BUCKET, Some(&old), ("id", "secret-key-x"), dir);
        assert_eq!(t.endpoint.as_deref(), Some("https://lake-1:8443"));
        assert_eq!(t.connect.as_deref(), Some("[fd00::11]:8443"));
        assert_eq!(t.keep, 3);
        t.check().unwrap();
    }

    #[test]
    fn a_kits_target_gets_a_new_secret_for_the_same_user() {
        let own = std::path::Path::new("/etc/government-data/internal");
        let kit = std::path::Path::new("/etc/government-data/offsite/kit-tls");
        let mut t = target(&lake(), BUCKET, None, ("id-1", "old-secret"), own);
        assert_eq!(keys(Some(&t), kit), ("id-1".into(), "old-secret".into()));
        t.tls_dir = Some(kit.to_path_buf());
        let (id, secret) = keys(Some(&t), kit);
        assert_eq!(id, "id-1");
        assert_ne!(secret, "old-secret");
        assert!(secret.len() >= 40);
        let (id, _) = keys(None, kit);
        assert_ne!(id, "id-1");
    }

    #[test]
    fn the_core_is_asked_again_a_day_later_an_hour_after_a_failure_or_for_the_kits_files() {
        let dir = std::path::Path::new("/etc/government-data/internal");
        let now = Utc::now();
        let t = target(&lake(), BUCKET, None, ("id", "secret"), dir);
        let mut state = State::default();
        assert!(due(None, &state, dir, now));
        assert!(due(Some(&t), &state, dir, now));
        state.refreshed = Some(now - chrono::Duration::minutes(90));
        assert!(!due(Some(&t), &state, dir, now));
        state.failed = Some(super::super::Failure {
            at: now,
            why: "x".into(),
        });
        assert!(due(Some(&t), &state, dir, now));
        state.failed = None;
        state.refreshed = Some(now - chrono::Duration::hours(25));
        assert!(due(Some(&t), &state, dir, now));
        state.refreshed = Some(now);
        let kit = std::path::Path::new("/etc/government-data/offsite/kit-tls");
        assert!(due(Some(&t), &state, kit, now));
    }
}
