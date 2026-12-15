//! The `updater/v1` calls of a module's lifecycle (decision 0009, point
//! 6): its OIDC clients, its purge, and the agent's audit events with
//! their outbox.
//!
//! | Call | Method |
//! | --- | --- |
//! | `PUT /updater/v1/modules/{module}/clients` | [`UpdaterApi::put_clients`] |
//! | `POST /updater/v1/modules/{module}/clients/disable` | [`UpdaterApi::disable_clients`] |
//! | `DELETE /updater/v1/modules/{module}` | [`UpdaterApi::delete_module`] |
//! | `POST /updater/v1/audit` | [`UpdaterApi::audit`], [`Outbox`] |
//! | `GET /updater/v1/removal/{module}` | [`UpdaterApi::removal_refusals`] (decision 0015) |
//!
//! A client's secret travels in a request body only, over mTLS; no body is
//! logged and an error carries the core's `error` text only.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use module_manifest::{RoleClaim, TokenAlg};
use serde::{Deserialize, Serialize};

use super::UpdaterApi;
use crate::module_secrets::Secret;

/// The body of `PUT …/clients`: the module's clients, each with its
/// secret; a client it does not name is disabled.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Clients {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub people: Option<PeopleClient>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineClient>,
}

/// The people's client as the manifest declares it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeopleClient {
    pub redirect_paths: Vec<String>,
    pub logout_paths: Vec<String>,
    pub alg: TokenAlg,
    pub pkce: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_claim: Option<RoleClaim>,
    pub secret: Secret,
    /// The previous secret is accepted too, for at most one hour (a
    /// rotation).
    pub keep_previous: bool,
}

/// The machine client: the capabilities it consumes, its audiences and
/// the capabilities the module requires (by which the core grants some
/// audiences; left out when empty, for a core that predates it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MachineClient {
    pub capabilities: Vec<String>,
    pub audiences: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    pub secret: Secret,
    pub keep_previous: bool,
}

/// What the core answers to `PUT …/clients`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ClientsAnswer {
    pub issuer: String,
    #[serde(default)]
    pub people_client_id: Option<String>,
    #[serde(default)]
    pub machine_client_id: Option<String>,
}

/// An agent's act, recorded in the core's audit chain with the agent's
/// machine as the actor: no secret, no person, no host user, no data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    /// `ModuleAdded`, `ModuleRemoved`, `ModulePurgeStarted`,
    /// `ModulePurged`, `ModuleSecretsRotated`.
    pub event: String,
    pub module: String,
    pub version: String,
    /// `succeeded` or `failed`.
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A module's refusal of a removal (decision 0015): its reason and counts,
/// never data.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RemovalRefusal {
    pub module: String,
    pub reason: String,
    #[serde(default)]
    pub counts: std::collections::BTreeMap<String, u64>,
}

#[derive(Deserialize)]
struct Refusals {
    refusals: Vec<RemovalRefusal>,
}

/// A module name as a path segment.
pub(super) fn segment(module: &str) -> Result<&str, String> {
    let ok = !module.is_empty()
        && module
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if ok {
        Ok(module)
    } else {
        Err(format!("{module:?} cannot name a module in a call"))
    }
}

impl UpdaterApi {
    /// `PUT /updater/v1/modules/{module}/clients`: register or update the
    /// module's clients and enable them. Sending the same secret again
    /// changes nothing.
    pub fn put_clients(&self, module: &str, clients: &Clients) -> Result<ClientsAnswer, String> {
        let path = format!("/modules/{}/clients", segment(module)?);
        let body = serde_json::to_value(clients).map_err(|e| e.to_string())?;
        let answer = self.call("PUT", &path, Some(&body))?;
        serde_json::from_value(answer)
            .map_err(|e| format!("PUT {}{path}: its answer does not read: {e}", super::PREFIX))
    }

    /// `PUT /updater/v1/modules/{module}/lake-stores` (decision 0019): each
    /// store made with its keys; the answer says what became of each.
    pub fn put_lake_stores(
        &self,
        module: &str,
        stores: &std::collections::BTreeMap<String, crate::modules::lake::StoreKeys>,
    ) -> Result<Vec<crate::modules::lake::StoreAnswer>, String> {
        #[derive(serde::Deserialize)]
        struct Answer {
            stores: Vec<crate::modules::lake::StoreAnswer>,
        }
        let path = format!("/modules/{}/lake-stores", segment(module)?);
        let body = serde_json::json!({ "stores": stores });
        let answer = self.call("PUT", &path, Some(&body))?;
        serde_json::from_value::<Answer>(answer)
            .map(|a| a.stores)
            .map_err(|e| format!("PUT {}{path}: its answer does not read: {e}", super::PREFIX))
    }

    /// `GET /updater/v1/lake` (decision 0019, Open 1): the main lake's
    /// values, none before a lake machine is approved.
    pub fn lake_values(
        &self,
    ) -> Result<Option<std::collections::BTreeMap<String, String>>, String> {
        #[derive(serde::Deserialize)]
        struct Answer {
            values: Option<std::collections::BTreeMap<String, String>>,
        }
        let answer = self.call("GET", "/lake", None)?;
        serde_json::from_value::<Answer>(answer)
            .map(|a| a.values)
            .map_err(|e| format!("GET {}/lake: its answer does not read: {e}", super::PREFIX))
    }

    /// `GET /updater/v1/machines` (decision 0013, amendment of 2026-11-30):
    /// every other live machine with its names and address.
    pub fn machines(&self) -> Result<Vec<crate::module_hosts::Host>, String> {
        #[derive(serde::Deserialize)]
        struct Answer {
            machines: Vec<crate::module_hosts::Host>,
        }
        let answer = self.call("GET", "/machines", None)?;
        serde_json::from_value::<Answer>(answer)
            .map(|a| a.machines)
            .map_err(|e| {
                format!(
                    "GET {}/machines: its answer does not read: {e}",
                    super::PREFIX
                )
            })
    }

    /// `GET /updater/v1/mail` (core decision 0072, amended 2026-12-08):
    /// Settings → Mail for a module that sends mail itself, none while the
    /// mail is off or goes through Graph.
    pub fn module_mail(&self) -> Result<Option<crate::module_mail::ModuleMail>, String> {
        #[derive(serde::Deserialize)]
        struct Answer {
            mail: Option<crate::module_mail::ModuleMail>,
        }
        let answer = self.call("GET", "/mail", None)?;
        serde_json::from_value::<Answer>(answer)
            .map(|a| a.mail)
            .map_err(|e| format!("GET {}/mail: its answer does not read: {e}", super::PREFIX))
    }

    /// `GET /updater/v1/lake/drbd` (core decision 0109): the master's part
    /// of the lake's DRBD and the tool and kit the core serves; `None`
    /// from a core older than it (404).
    pub fn lake_drbd(&self) -> Result<Option<crate::lake_tiebreaker::Answer>, String> {
        let answer = match self.call("GET", "/lake/drbd", None) {
            Ok(answer) => answer,
            Err(e) if e.contains("answered 404") => return Ok(None),
            Err(e) => return Err(e),
        };
        serde_json::from_value(answer).map(Some).map_err(|e| {
            format!(
                "GET {}/lake/drbd: its answer does not read: {e}",
                super::PREFIX
            )
        })
    }

    /// `POST /updater/v1/lake/drbd/rollback` `{id, action}` (the user's
    /// ruling of 2026-12-13): an update's rollback point of the lake under
    /// DRBD; [`LakePoint::None`] from a core older than it (404).
    pub fn lake_rollback(
        &self,
        id: &str,
        action: updater::engine::LakeAction,
    ) -> Result<updater::engine::LakePoint, String> {
        let body = serde_json::json!({ "id": id, "action": action.as_str() });
        let answer = match self.call("POST", "/lake/drbd/rollback", Some(&body)) {
            Ok(answer) => answer,
            Err(e) if e.contains("answered 404") => return Ok(updater::engine::LakePoint::None),
            Err(e) => return Err(e),
        };
        serde_json::from_value::<crate::lake_room::PointAnswer>(answer)
            .map(|p| p.point())
            .map_err(|e| {
                format!(
                    "POST {}/lake/drbd/rollback: its answer does not read: {e}",
                    super::PREFIX
                )
            })
    }

    /// `GET /updater/v1/platform`: the platform's time zone (Settings →
    /// Platform), for the modules that show times themselves.
    pub fn platform_timezone(&self) -> Result<String, String> {
        #[derive(serde::Deserialize)]
        struct Answer {
            timezone: String,
        }
        let answer = self.call("GET", "/platform", None)?;
        serde_json::from_value::<Answer>(answer)
            .map(|a| a.timezone)
            .map_err(|e| {
                format!(
                    "GET {}/platform: its answer does not read: {e}",
                    super::PREFIX
                )
            })
    }

    /// `POST /updater/v1/modules/{module}/clients/disable`: no code, no
    /// token, refresh tokens revoked.
    pub fn disable_clients(&self, module: &str) -> Result<(), String> {
        let path = format!("/modules/{}/clients/disable", segment(module)?);
        self.call("POST", &path, Some(&serde_json::json!({})))
            .map(|_| ())
    }

    /// `DELETE /updater/v1/modules/{module}`: the purge of its clients,
    /// managed policies, their assignments and its actions.
    pub fn delete_module(&self, module: &str) -> Result<(), String> {
        let path = format!("/modules/{}", segment(module)?);
        self.call("DELETE", &path, None).map(|_| ())
    }

    /// `GET /updater/v1/removal/{module}`: every installed module's
    /// refusal of `module`'s removal (none: it may go).
    pub fn removal_refusals(&self, module: &str) -> Result<Vec<RemovalRefusal>, String> {
        let path = format!("/removal/{}", segment(module)?);
        let answer = self.call("GET", &path, None)?;
        serde_json::from_value::<Refusals>(answer)
            .map(|r| r.refusals)
            .map_err(|e| format!("GET {}{path}: its answer does not read: {e}", super::PREFIX))
    }

    /// `GET /updater/v1/modules/{module}/gates`: for each of its roles
    /// with an approved machine whose address is known, the first such
    /// machine's name and address (decision 0009, amendment of 2026-11-30).
    pub fn gates(&self, module: &str) -> Result<crate::gate_routes::Gates, String> {
        let path = format!("/modules/{}/gates", segment(module)?);
        let answer = self.call("GET", &path, None)?;
        serde_json::from_value(answer)
            .map_err(|e| format!("GET {}{path}: its answer does not read: {e}", super::PREFIX))
    }

    /// `POST /updater/v1/audit`: one event.
    pub fn audit(&self, event: &AuditEvent) -> Result<(), String> {
        let body = serde_json::to_value(event).map_err(|e| e.to_string())?;
        self.call("POST", "/audit", Some(&body)).map(|_| ())
    }
}

/// The events the core could not take, one JSON line each
/// (`/var/lib/government-data/updater/audit-outbox.jsonl`, `0600`), sent in
/// order when the service starts.
#[derive(Debug, Clone)]
pub struct Outbox {
    pub path: PathBuf,
}

impl Outbox {
    pub fn new(paths: &crate::paths::Paths) -> Self {
        Self {
            path: paths.audit_outbox(),
        }
    }

    /// Send `event`; when the core does not take it, keep it for later
    /// (a warning, not a failure).
    pub fn send(&self, api: &UpdaterApi, event: &AuditEvent) -> Result<(), String> {
        let Err(err) = api.audit(event) else {
            return Ok(());
        };
        tracing::warn!(
            event = %event.event,
            module = %event.module,
            "the audit event waits in the outbox: {err}"
        );
        self.keep(event)
    }

    /// Keep `event` for later, without trying to send it.
    pub fn keep(&self, event: &AuditEvent) -> Result<(), String> {
        let line = serde_json::to_string(event).map_err(|e| e.to_string())?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&self.path)
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        writeln!(f, "{line}")
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("{}: {e}", self.path.display()))
    }

    /// Every waiting event sent in order, up to the first the core does
    /// not take; those left stay. How many were sent.
    pub fn flush(&self, api: &UpdaterApi) -> Result<usize, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(format!("{}: {e}", self.path.display())),
        };
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let mut sent = 0;
        for line in &lines {
            let event: AuditEvent = serde_json::from_str(line)
                .map_err(|e| format!("{}: a line does not read: {e}", self.path.display()))?;
            if let Err(err) = api.audit(&event) {
                tracing::debug!("the audit outbox waits: {err}");
                break;
            }
            sent += 1;
        }
        if sent == lines.len() {
            std::fs::remove_file(&self.path)
                .map_err(|e| format!("{}: {e}", self.path.display()))?;
        } else if sent > 0 {
            let rest: String = lines[sent..].iter().map(|l| format!("{l}\n")).collect();
            let tmp = self.path.with_extension("partial");
            let _ = std::fs::remove_file(&tmp);
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)
                .map_err(|e| format!("{}: {e}", tmp.display()))?;
            f.write_all(rest.as_bytes())
                .and_then(|()| f.sync_all())
                .and_then(|()| std::fs::rename(&tmp, &self.path))
                .map_err(|e| format!("{}: {e}", self.path.display()))?;
        }
        Ok(sent)
    }
}

#[cfg(test)]
#[path = "modules_tests.rs"]
mod tests;
