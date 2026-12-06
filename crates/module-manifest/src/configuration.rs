//! `configuration:`: what part of an entity's configuration release a
//! module imports (quality-sdk decision 0024, point 14). The agent names
//! no module: it runs the one-shot `service` of the module that consumes
//! `dashboards`, with the release's `dashboards/` mounted read-only at
//! `path`; and it hands the catalog (datasets, mappings, rules, sources,
//! campaigns, schedules) to the module that consumes `catalog` (core
//! decision 0107), whose `service` serves `path` on the module's internal
//! route (`PUT <path>/{version}`, `GET <path>`, `PUT
//! <path>/{version}/dashboards`), with the agent's certificate.
//!
//! ```yaml
//! configuration:
//!   consumes: dashboards
//!   service: superset-config
//!   path: /run/qd-configuration
//! ```

use serde::Deserialize;

use crate::validate::{check_service, invalid};
use crate::ManifestError;

/// The parts of a configuration release a module may consume.
pub const CONSUMABLE: &[&str] = &["dashboards", "catalog"];

/// The release's catalog, which a module's server takes over HTTP.
pub const CATALOG: &str = "catalog";

/// A module's `configuration:`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Configuration {
    /// The release's part it imports: `dashboards` or `catalog`.
    pub consumes: String,
    /// Its one-shot Compose service that imports it (`dashboards`), or the
    /// service that serves it (`catalog`).
    pub service: String,
    /// Where the service reads it, an absolute path in its container
    /// (`dashboards`), or the path it serves it under (`catalog`).
    pub path: String,
}

pub(crate) fn validate(c: &Configuration, oneshot: &[String]) -> Result<(), ManifestError> {
    if !CONSUMABLE.contains(&c.consumes.as_str()) {
        return Err(invalid(format!(
            "configuration.consumes: {:?} is not one of {CONSUMABLE:?}",
            c.consumes
        )));
    }
    check_service("configuration.service", &c.service)?;
    if oneshot.contains(&c.service) {
        return Err(invalid(format!(
            "configuration.service: {:?} runs at every start (health.oneshot); the import is a service of its own",
            c.service
        )));
    }
    let plain = c.path.starts_with('/')
        && c.path.len() > 1
        && !c.path.ends_with('/')
        && c.path[1..]
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.contains(char::is_whitespace));
    if !plain {
        return Err(invalid(format!(
            "configuration.path: {:?} is not an absolute path",
            c.path
        )));
    }
    Ok(())
}
