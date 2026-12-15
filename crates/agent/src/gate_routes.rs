//! The routes of modules whose `route` is `via: gate` (decision 0009,
//! amendment of 2026-11-30): the service runs on a machine of the module's
//! role, not on the master, and the core's Traefik reaches it through that
//! machine's gate, by its address (the master's containers do not read the
//! host's `/etc/hosts`), verified under its name against the installation's
//! CA and presenting the master's machine certificate. Both files are the
//! core's, in the folder Traefik watches: `machines-ca.crt` and
//! `app-machine.pem`.
//!
//! The core names the machine (`GET /updater/v1/modules/{module}/gates`);
//! the agent asks before each round ([`sync`]), so a role machine approved
//! after `add` gets its route without a person, and one retired loses it.
//! [`crate::routes::sync`] leaves these files alone.

use std::collections::BTreeMap;
use std::path::Path;

use module_manifest::{gate_role, Manifest, Route};

use crate::route_site::Site;
use serde::Deserialize;

/// A role's machine, as the core names it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Gate {
    pub name: String,
    pub address: String,
}

/// The core's answer: each role's machine, by role.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Gates {
    #[serde(default)]
    pub roles: BTreeMap<String, Gate>,
}

/// Whether `m`'s route goes through a role machine's gate.
pub fn via_gate(m: &Manifest) -> bool {
    m.route.as_ref().is_some_and(Route::via_gate)
}

/// The route file of `module` serving `route` on `site` through `gate`;
/// `None` when the machine's name or address cannot be written into it.
pub fn render(module: &str, route: &Route, gate: &Gate, site: &Site) -> Option<String> {
    let name_ok = !gate.name.is_empty()
        && gate
            .name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    let address = gate.address.parse::<std::net::IpAddr>().ok()?;
    if !name_ok {
        return None;
    }
    let host = match address {
        std::net::IpAddr::V4(a) => a.to_string(),
        std::net::IpAddr::V6(a) => format!("[{a}]"),
    };
    let name = format!("module-{module}");
    let path = &route.path;
    let (server_name, port) = (&gate.name, route.port);
    let dir = "/etc/traefik/dynamic";
    let (domain, resolver) = (&site.domain, site.resolver);
    let s3 = crate::routes::s3_router(&name, route, site);
    Some(format!(
        r#"# Written by government-data-agent from the module {module:?}'s manifest
# (module.yaml, its route via the gate of its role's machine {server_name});
# rewritten before each round, removed with the module or the machine.
http:
  routers:
    {name}:
      rule: "Host(`{domain}`) && (Path(`{path}`) || PathPrefix(`{path}/`))"
      entryPoints: [websecure]
      tls:
        certResolver: "{resolver}"
      priority: 50
      service: {name}
      middlewares: [module-chain@file]
{s3}  services:
    {name}:
      loadBalancer:
        serversTransport: {name}-gate
        servers:
          - url: "https://{host}:{port}"
  serversTransports:
    {name}-gate:
      serverName: "{server_name}"
      rootCAs:
        - {dir}/machines-ca.crt
      certificates:
        - certFile: {dir}/app-machine.pem
          keyFile: {dir}/app-machine.pem
"#
    ))
}

/// Write the route of every module of `installed` whose route is `via:
/// gate` into `dir`, on `site`, from `gates` (the core's answer for a module); a
/// module whose role has no machine, or whose answer did not come, loses
/// its file only when the core answered. Each module's error is returned
/// with its name; the others go on.
pub fn sync(
    dir: &Path,
    installed: &[(String, Option<Manifest>)],
    gates: &dyn Fn(&str) -> Result<Gates, String>,
    site: &Result<Site, String>,
) -> Vec<(String, String)> {
    let mut failed = Vec::new();
    for (module, manifest) in installed {
        let Some(m) = manifest.as_ref().filter(|m| via_gate(m)) else {
            continue;
        };
        let Some(route) = &m.route else { continue };
        let done = gates(module).and_then(|answer| {
            let role = gate_role(route, m.topology.as_ref())
                .ok_or_else(|| "no role runs the route's service".to_string())?;
            match answer.roles.get(&role.name) {
                Some(gate) => {
                    let site = site.as_ref().map_err(Clone::clone)?;
                    let text = render(module, route, gate, site).ok_or_else(|| {
                        format!("the machine of {} cannot be written in a route", role.name)
                    })?;
                    crate::routes::write(dir, module, &text)
                }
                None => crate::routes::remove(dir, module),
            }
        });
        if let Err(e) = done {
            failed.push((module.clone(), e));
        }
    }
    failed
}

#[cfg(test)]
#[path = "gate_routes_tests.rs"]
mod tests;
