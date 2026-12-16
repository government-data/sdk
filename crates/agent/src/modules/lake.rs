//! What a module of the master gets from the lake (decision 0019, point 4
//! and Open 1): the main lake's values, once a lake machine is approved,
//! and its stores, each a bucket of its own with one user whose keys the
//! agent issues in the module's `secrets/` and sends to the core, which
//! asks the lake to make them (`PUT /updater/v1/modules/{module}/
//! lake-stores`). Sending them again changes nothing. No key is logged.

use std::collections::BTreeMap;

use module_manifest::{store_secrets, Manifest, SecretContent};

use super::provision::Provision;
use crate::module_secrets::Secret;

/// The `.env` keys of the main lake's values, as the core answers them.
pub const LAKE_KEYS: &[&str] = &["QD_LAKE_NAME", "QD_LAKE_GATE", "QD_LAKE_WAREHOUSE"];
/// The prefix of each store's `.env` key: `QD_LAKE_STORE_<NAME>`, its bucket.
pub const STORE_PREFIX: &str = "QD_LAKE_STORE_";
/// The capability whose values and stores these are.
pub const LAKE: &str = "lake";

/// A store's keys, as the core is sent them.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StoreKeys {
    pub access_key: Secret,
    pub secret_key: Secret,
}

/// What became of a store, as the core answers it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct StoreAnswer {
    pub name: String,
    pub bucket: String,
    /// `made`, `present` or `failed`.
    pub state: String,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Whether `m` requires the lake (not optionally): it waits for the
/// lake's values.
pub fn requires_lake(m: &Manifest) -> bool {
    m.requires
        .capabilities
        .iter()
        .any(|c| c.name == LAKE && !c.optional)
}

/// The `.env` key of the store `name`.
pub fn store_key(name: &str) -> String {
    format!(
        "{STORE_PREFIX}{}",
        name.to_ascii_uppercase().replace('-', "_")
    )
}

/// What a provision that ran out of waiting for a lake machine says.
pub const NO_LAKE_YET: &str = "no lake machine is approved yet";

/// Whether `err` is a provision that ran out of waiting for a lake machine
/// (the install pauses on it: decision 0004, manual install of 2026-12-15).
pub fn waits_for_lake(err: &str) -> bool {
    err.contains(NO_LAKE_YET)
}

/// The lake's values and each store's bucket for `m`'s `.env`; none when
/// it does not require the lake, or the core has no `lake-values`. The values are waited for
/// ([`Provision::lake_values`]); a store the lake did not make fails it,
/// to be tried again.
pub fn lake_env(p: &dyn Provision, m: &Manifest) -> Result<Vec<(String, String)>, String> {
    if !requires_lake(m) {
        return Ok(Vec::new());
    }
    // An older core has no such read, or none answers: the lake's values
    // stay the person's (decision 0013, Open 1, as before).
    let has = |f: crate::host::Features| f.has(crate::host::Features::LAKE_VALUES);
    if !p.features().is_ok_and(has) {
        return Ok(Vec::new());
    }
    let values = p.lake_values()?.ok_or_else(|| {
        format!(
            "{} requires the lake, and {NO_LAKE_YET}: join a lake machine \
             in Settings → Machines, approve it, then run the command again",
            m.name
        )
    })?;
    let mut env: Vec<(String, String)> = LAKE_KEYS
        .iter()
        .filter_map(|k| Some(((*k).to_string(), values.get(*k)?.clone())))
        .collect();
    let names: Vec<&String> = m.stores().collect();
    if names.is_empty() {
        return Ok(env);
    }
    let uid = m.secrets.uid;
    let mut stores = BTreeMap::new();
    for name in &names {
        let [access, secret] = store_secrets(name);
        p.ensure_secret(&m.name, &access, SecretContent::Random { bytes: 16 }, uid)?;
        p.ensure_secret(&m.name, &secret, SecretContent::Random { bytes: 32 }, uid)?;
        let keys = StoreKeys {
            access_key: p.secret(&m.name, &access)?,
            secret_key: p.secret(&m.name, &secret)?,
        };
        stores.insert((*name).clone(), keys);
    }
    let answers = p.put_lake_stores(&m.name, &stores)?;
    for name in names {
        let answer = answers
            .iter()
            .find(|a| &a.name == name)
            .ok_or_else(|| format!("{}: the core did not answer the store {name}", m.name))?;
        if answer.state == "failed" {
            return Err(format!(
                "{}: the lake did not make the store {name}: {}",
                m.name,
                answer.detail.as_deref().unwrap_or("no detail")
            ));
        }
        env.push((store_key(name), answer.bucket.clone()));
    }
    Ok(env)
}
