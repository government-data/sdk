//! government-data's API as the engine asks it: the `updater/v1` protocol
//! (decision 0003), served by government-data on its `internal` entry point
//! with mTLS. The agent holds a client only, behind the [`Transport`] port:
//! the real one is HTTPS with the agent's certificate ([`tls`]), the tests use a local
//! fake server.
//!
//! | Call | `Host` |
//! | --- | --- |
//! | `PUT /updater/v1/state` | `save` (its failure is ignored) |
//! | `GET /updater/v1/orders` | `orders` (no answer: approval and no request) |
//! | `PUT /updater/v1/maintenance` | `maintenance` |
//! | `GET /updater/v1/drain?horizon_secs=N` | `drain` |
//! | `GET /updater/v1/version` | the version part of `healthy`; its `features` (decision 0009); whether it holds a registry token (decision 0021) |
//! | `PUT /updater/v1/modules` | which modules are installed (after a start, and when the agent starts) |
//! | `POST /updater/v1/request` | "Update now" for a person on the server (`update`, decision 0007) |
//! | `PUT /updater/v1/registry` | the registry's token for the clusters ([`crate::registry`], decision 0013) |
//! | `PUT /updater/v1/modules/{module}/role-secrets` | a module's roles' secrets ([`crate::role_secrets`], decision 0013) |
//! | a module's clients, purge and audit | [`modules`] (decision 0009) |
//! | `GET /updater/v1/modules/{module}/gates` | a route `via: gate`'s machine ([`crate::gate_routes`], decision 0009) |
//! | `POST`/`GET /updater/v1/modules/{module}/role-backups…` | a role's volume dumped on its machines ([`crate::role_backups`], decision 0020) |
//! | `GET /updater/v1/machines/rollout` | whether each joined machine runs the installed version (`machines` of the engine's host) |
//! | `PUT`/`GET /updater/v1/configuration…` | an entity's configuration release ([`configuration`], decision 0024) |
//! | `GET`/`POST /updater/v1/machines/renew` | every machine's certificate renewed now ([`crate::renew_all`], `qd renew`) |
//! | `GET /updater/v1/lake/drbd` | the master's part of the lake's DRBD ([`crate::lake_tiebreaker`], core decision 0109) |
//! | `…/updater/v1/seed/quality/sources…` | the seed's calls of `qd config seed` ([`crate::configuration::seed`]), on the catalog's module |

use std::time::Duration;

use aws_client::http::{Request, Transport};
use serde_json::{json, Value};
use updater::engine::{Drain, ReplicaState};
use updater::policy::Orders;
use updater::state::State;

use crate::host::{Api, Features, InstalledModule};

pub mod config_orders;
pub mod configuration;
pub mod internal_files;
pub mod modules;
pub mod renew;
pub mod tls;

/// The protocol's prefix.
pub const PREFIX: &str = "/updater/v1";

/// What a call's error says when government-data did not answer it: the
/// connection or its TLS failed (not an HTTP error answer).
const NO_ANSWER: &str = "government-data does not answer";

/// Whether `err`, from a call of [`UpdaterApi`], is one government-data did
/// not answer (no connection, or a TLS handshake that failed).
pub fn no_answer(err: &str) -> bool {
    err.contains(NO_ANSWER)
}

/// The `updater/v1` client.
pub struct UpdaterApi {
    base: String,
    transport: Box<dyn Transport>,
    /// The installation's paths, to send the release origin with the state
    /// (decision 0032); none from [`UpdaterApi::new`].
    origin: Option<crate::paths::Paths>,
}

impl std::fmt::Debug for UpdaterApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdaterApi")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

/// Where a module takes a call of the agent: its name and the path its
/// service serves the call under (its manifest's `configuration.path`, core
/// decision 0107).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleAt {
    pub module: String,
    pub path: String,
}

impl UpdaterApi {
    /// `base`: government-data's internal entry point (`https://host:port`,
    /// with the path its API is served under, `/api` behind Traefik).
    pub fn new(base: &str, transport: Box<dyn Transport>) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            transport,
            origin: None,
        }
    }

    /// The client the settings name, with the agent's certificates at
    /// `paths`.
    pub fn from_settings(
        settings: &crate::config::ApiSettings,
        paths: &crate::paths::Paths,
    ) -> Result<Self, String> {
        let files = internal_files::InternalFiles::new(paths);
        files.finish_pending()?;
        let transport = tls::Internal::new(files, settings.connect)?;
        let mut api = Self::new(&settings.url, Box::new(transport));
        api.origin = Some(paths.clone());
        Ok(api)
    }

    /// `POST /updater/v1/request`: "Update now" for a person on the server
    /// (decision 0007); the request's id. government-data answers 409 while an
    /// update is under way. The body is an empty object, so the request
    /// has a length: government-data reads none.
    pub fn request_update(&self) -> Result<String, String> {
        let v = self.call("POST", "/request", Some(&json!({})))?;
        v["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| format!("POST {PREFIX}/request: no `id` in its answer"))
    }

    /// `GET {base}{path}` of the core's API as bytes (`/install/...`, the
    /// files the core serves to anyone, which the caller checks).
    pub fn get_bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        let url = format!("{}{path}", self.base);
        let r = self
            .transport
            .send(Request::new("GET", &url))
            .map_err(|e| format!("GET {path}: {NO_ANSWER}: {e}"))?;
        if (200..300).contains(&r.status) {
            Ok(r.body)
        } else {
            Err(format!("GET {path}: government-data answered {}", r.status))
        }
    }

    /// One call; its JSON answer (`null` when it has none).
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let url = format!("{}{PREFIX}{path}", self.base);
        self.send_json(method, &url, &format!("{method} {PREFIX}{path}"), body)
    }

    /// One call to `rest` (path and query) under a module's `at`, its
    /// status and JSON answer as they came, whatever the status: the
    /// seed's calls, which the config kit reads by status. Neither body is
    /// logged.
    pub(crate) fn module_answer(
        &self,
        at: &ModuleAt,
        method: &str,
        rest: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), String> {
        let root = self.base.strip_suffix("/api").unwrap_or(&self.base);
        let url = format!("{root}/modules/{}{}{rest}", at.module, at.path);
        let mut request = Request::new(method, &url);
        request
            .headers
            .push(("accept".into(), "application/json".into()));
        if let Some(body) = body {
            request
                .headers
                .push(("content-type".into(), "application/json".into()));
            request.body = body.to_string().into_bytes();
        }
        let r = self.transport.send(request).map_err(|e| {
            let path = rest.split('?').next().unwrap_or(rest);
            format!(
                "{method} {}{path} of {}: {NO_ANSWER}: {e}",
                at.path, at.module
            )
        })?;
        Ok((
            r.status,
            serde_json::from_slice(&r.body).unwrap_or(Value::Null),
        ))
    }

    /// One call to `rest` under a module's `at` on its internal route
    /// (`/modules/<module><path>`, beside the core's `/api`); its JSON
    /// answer.
    pub(crate) fn call_module(
        &self,
        at: &ModuleAt,
        method: &str,
        rest: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        let root = self.base.strip_suffix("/api").unwrap_or(&self.base);
        let url = format!("{root}/modules/{}{}{rest}", at.module, at.path);
        let what = format!("{method} {}{rest} of {}", at.path, at.module);
        self.send_json(method, &url, &what, body)
    }

    /// As [`Self::call_module`], with any answer's status and JSON (`Null`
    /// when it has none); `Err` only when the module did not answer.
    pub(crate) fn call_module_answer(
        &self,
        at: &ModuleAt,
        method: &str,
        rest: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), String> {
        let root = self.base.strip_suffix("/api").unwrap_or(&self.base);
        let url = format!("{root}/modules/{}{}{rest}", at.module, at.path);
        let mut request = Request::new(method, &url);
        request
            .headers
            .push(("accept".into(), "application/json".into()));
        if let Some(body) = body {
            request
                .headers
                .push(("content-type".into(), "application/json".into()));
            request.body = body.to_string().into_bytes();
        }
        let r = self.transport.send(request).map_err(|e| {
            format!(
                "{method} {}{rest} of {}: {NO_ANSWER}: {e}",
                at.path, at.module
            )
        })?;
        let answer: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
        Ok((r.status, answer))
    }

    fn send_json(
        &self,
        method: &str,
        url: &str,
        what: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        let mut request = Request::new(method, url);
        request
            .headers
            .push(("accept".into(), "application/json".into()));
        if let Some(body) = body {
            request
                .headers
                .push(("content-type".into(), "application/json".into()));
            request.body = body.to_string().into_bytes();
        }
        let r = self
            .transport
            .send(request)
            .map_err(|e| format!("{what}: {NO_ANSWER}: {e}"))?;
        let answer: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
        if (200..300).contains(&r.status) {
            return Ok(answer);
        }
        let why = answer["error"].as_str().unwrap_or_default();
        let why: String = why.chars().take(300).collect();
        Err(
            format!("{what}: government-data answered {} {why}", r.status)
                .trim_end()
                .to_string(),
        )
    }
}

/// The machines' renewals (`qd renew`): a core without the route answers
/// 404, which `look` says as `None`.
impl crate::renew_all::Machines for UpdaterApi {
    fn look(&self) -> Result<Option<Vec<crate::renew_all::Line>>, String> {
        match self.call("GET", "/machines/renew", None) {
            Ok(v) => renewal_lines(v).map(Some),
            Err(e) if e.contains("answered 404") => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn ask(&self) -> Result<Vec<crate::renew_all::Line>, String> {
        renewal_lines(self.call("POST", "/machines/renew", Some(&json!({})))?)
    }
}

fn renewal_lines(v: Value) -> Result<Vec<crate::renew_all::Line>, String> {
    #[derive(serde::Deserialize)]
    struct Answer {
        machines: Vec<crate::renew_all::Line>,
    }
    serde_json::from_value::<Answer>(v)
        .map(|a| a.machines)
        .map_err(|e| format!("{PREFIX}/machines/renew: {e}"))
}

impl crate::lake_tiebreaker::Fetch for UpdaterApi {
    fn fetch(&self, path: &str) -> Result<Vec<u8>, String> {
        self.get_bytes(path)
    }
}

impl crate::registry::TokenSink for UpdaterApi {
    fn features(&self) -> Result<Features, String> {
        Api::features(self)
    }

    /// The body holds the password: it is sent, never logged, and an
    /// error says only the call and government-data's answer.
    fn put_registry(&self, t: &crate::registry::RegistryToken) -> Result<(), String> {
        let body = json!({
            "host": t.host,
            "username": t.username,
            "password": t.password,
            "expires_at": t.expires_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        });
        self.call("PUT", "/registry", Some(&body)).map(|_| ())
    }

    /// `GET /updater/v1/version`'s `registry_token`; a core that predates
    /// it does not say.
    fn holds_token(&self) -> Result<Option<bool>, String> {
        let v = self.call("GET", "/version", None)?;
        Ok(v["registry_token"].as_bool())
    }
}

impl Api for UpdaterApi {
    fn lake_disks(&self) -> Result<Vec<crate::lake_room::LakeDisk>, String> {
        Ok(self.lake_drbd()?.map(|a| a.disks).unwrap_or_default())
    }
    fn lake_pools(&self) -> Result<crate::lake_pools::LakePools, String> {
        Ok(self.lake_drbd()?.map(|a| a.pools).unwrap_or_default())
    }
    fn lake_point(&self) -> Result<updater::engine::LakePoint, String> {
        Ok(self
            .lake_drbd()?
            .and_then(|a| a.rollback_point)
            .map_or(updater::engine::LakePoint::None, |p| p.point()))
    }
    fn lake_rollback(
        &self,
        id: &str,
        action: updater::engine::LakeAction,
    ) -> Result<updater::engine::LakePoint, String> {
        UpdaterApi::lake_rollback(self, id, action)
    }
    fn put_state(&self, state: &State) -> Result<(), String> {
        let mut body = serde_json::to_value(state).map_err(|e| e.to_string())?;
        // The release origin and a move announced, taken or failed
        // (decision 0032): the Updates page shows them. A core that
        // predates it ignores the field.
        if let Some(origin) = self.origin.as_ref().and_then(crate::origin::report) {
            body["origin"] = origin;
        }
        self.call("PUT", "/state", Some(&body)).map(|_| ())
    }

    fn orders(&self) -> Orders {
        match self.call("GET", "/orders", None) {
            Ok(v) => serde_json::from_value(v).unwrap_or_else(|e| {
                tracing::warn!("orders that do not read (approval is expected): {e}");
                Orders::default()
            }),
            Err(e) => {
                tracing::debug!("no orders (approval is expected): {e}");
                Orders::default()
            }
        }
    }

    fn maintenance(&self, reason: Option<&str>, lasts: Duration) -> Result<(), String> {
        let body = match reason {
            Some(r) => json!({ "active": true, "reason": r, "secs": lasts.as_secs() }),
            None => json!({ "active": false }),
        };
        self.call("PUT", "/maintenance", Some(&body)).map(|_| ())
    }

    fn drain(&self, horizon: Duration) -> Result<Drain, String> {
        let path = format!("/drain?horizon_secs={}", horizon.as_secs());
        let v = self.call("GET", &path, None)?;
        let drained = v["drained"]
            .as_bool()
            .ok_or_else(|| format!("GET {PREFIX}/drain: no `drained` in its answer"))?;
        let n = |k: &str| v[k].as_u64().unwrap_or_default();
        Ok(Drain {
            drained,
            running: n("running"),
            deploying: n("deploying"),
            scheduled_soon: n("scheduled_soon"),
        })
    }

    fn version(&self) -> Result<String, String> {
        let v = self.call("GET", "/version", None)?;
        v["version"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| format!("GET {PREFIX}/version: no `version` in its answer"))
    }

    fn put_modules(&self, modules: &[InstalledModule]) -> Result<(), String> {
        let body = json!({ "modules": modules });
        self.call("PUT", "/modules", Some(&body)).map(|_| ())
    }

    /// The body holds the secrets' values: sent, never logged, and an
    /// error says only the call and government-data's answer.
    fn put_role_secrets(
        &self,
        module: &str,
        secrets: &crate::role_secrets::RoleSecrets,
    ) -> Result<(), String> {
        let path = format!("/modules/{}/role-secrets", modules::segment(module)?);
        let body = serde_json::to_value(secrets).map_err(|e| e.to_string())?;
        self.call("PUT", &path, Some(&body)).map(|_| ())
    }

    /// A core that predates `features` answers without it: none.
    fn features(&self) -> Result<Features, String> {
        let v = self.call("GET", "/version", None)?;
        let names = v["features"].as_array().map(|a| {
            a.iter()
                .filter_map(|f| f.as_str().map(str::to_string))
                .collect()
        });
        Ok(Features(names.unwrap_or_default()))
    }

    /// A core without the route answers 404: an error, so the update is
    /// refused. A state it names that this agent does not know is
    /// `unknown`.
    fn replica(&self, module: &str) -> Result<ReplicaState, String> {
        let path = format!("/modules/{module}/replica");
        let v = self.call("GET", &path, None)?;
        v["state"]
            .as_str()
            .map(ReplicaState::parse)
            .ok_or_else(|| format!("GET {PREFIX}{path}: no `state` in its answer"))
    }

    fn request_role_backup(
        &self,
        module: &str,
        id: &str,
        volumes: &[crate::role_backups::RoleVolume],
    ) -> Result<(), String> {
        let path = format!("/modules/{}/role-backups", modules::segment(module)?);
        let body = json!({ "id": id, "volumes": volumes });
        self.call("POST", &path, Some(&body)).map(|_| ())
    }

    fn rollout(&self) -> Result<Vec<updater::engine::Machine>, String> {
        #[derive(serde::Deserialize)]
        struct One {
            name: String,
            role: String,
            #[serde(default)]
            required: bool,
            state: String,
            #[serde(default)]
            detail: Option<String>,
            #[serde(default)]
            logs: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct Answer {
            machines: Vec<One>,
        }
        let path = "/machines/rollout";
        let v = self.call("GET", path, None)?;
        let a: Answer =
            serde_json::from_value(v).map_err(|e| format!("GET {PREFIX}{path}: {e}"))?;
        Ok(a.machines
            .into_iter()
            .map(|m| updater::engine::Machine {
                state: updater::engine::MachineState::parse(&m.state, m.detail),
                name: m.name,
                role: m.role,
                required: m.required,
                logs: m.logs.filter(|l| !l.trim().is_empty()),
            })
            .collect())
    }

    fn machine_clocks(&self) -> Result<Vec<crate::machine_clock::MachineClock>, String> {
        let path = "/machines/rollout";
        let v = self.call("GET", path, None)?;
        Ok(clocks_of(&v, chrono::Utc::now()))
    }

    fn role_backup(
        &self,
        module: &str,
        id: &str,
    ) -> Result<crate::role_backups::RoleBackupAnswer, String> {
        let ok = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
        if id.is_empty() || !id.chars().all(ok) {
            return Err(format!("{id:?} cannot name a backup in a call"));
        }
        let path = format!("/modules/{}/role-backups/{id}", modules::segment(module)?);
        let v = self.call("GET", &path, None)?;
        serde_json::from_value(v).map_err(|e| format!("GET {PREFIX}{path}: {e}"))
    }
}

/// The rollout's machines' clocks reported within five minutes of `now`
/// (an offline machine's last word is not its clock now).
fn clocks_of(
    v: &serde_json::Value,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<crate::machine_clock::MachineClock> {
    v["machines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["state"] != "offline")
        .filter_map(|m| {
            let c = &m["clock"];
            let at = chrono::DateTime::parse_from_rfc3339(c["reported_at"].as_str()?).ok()?;
            (now - at.with_timezone(&chrono::Utc) <= chrono::Duration::minutes(5)).then_some(())?;
            Some(crate::machine_clock::MachineClock {
                name: m["name"].as_str()?.to_string(),
                offset_ms: c["offset_ms"].as_i64()?,
                synchronized: c["synchronized"].as_bool(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
