//! A configuration release or a seed asked from Settings → Entity
//! configuration (core decision 0114), taken by the agent from the core:
//!
//! | Call | Method |
//! | --- | --- |
//! | `GET /updater/v1/config-orders/next` | [`UpdaterApi::next_config_order`] |
//! | `PUT /updater/v1/config-orders/{id}` | [`UpdaterApi::config_order_done`] |
//!
//! The core hands a seed's passwords once, with the order, and forgets
//! them; neither body is logged.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::UpdaterApi;

/// What a seed asks, as the page sends it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct SeedOrder {
    pub server: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub sql_user: Option<String>,
    #[serde(default)]
    pub reader: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub until: Option<u32>,
    #[serde(default)]
    pub undo: bool,
    #[serde(default)]
    pub to: Option<u32>,
    #[serde(default)]
    pub rebuild: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// A seed's passwords: never written, never logged.
#[derive(Default, Deserialize)]
pub struct Passwords {
    #[serde(default)]
    pub sql_password: String,
    #[serde(default)]
    pub reader_password: String,
}

impl std::fmt::Debug for Passwords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Passwords([redacted])")
    }
}

/// An order of the core.
#[derive(Debug, Deserialize)]
pub struct ConfigOrder {
    pub id: String,
    /// `upload` (a release to stage) or `seed`.
    pub kind: String,
    /// Who asked it (the person's e-mail).
    #[serde(default)]
    pub by: String,
    /// An upload: the archive's file name, its bytes (base64) and the
    /// `SHA256SUMS` text uploaded with it.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub archive: Option<String>,
    #[serde(default)]
    pub sums: Option<String>,
    #[serde(default)]
    pub seed: Option<SeedOrder>,
    #[serde(default)]
    pub passwords: Option<Passwords>,
}

/// What an order ended in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderOutcome {
    pub ok: bool,
    /// The release's version an upload was (when it read).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Why it failed, in a line.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// What it said (a seed: the kit's lines, masked).
    pub lines: Vec<String>,
}

impl UpdaterApi {
    /// The oldest order not taken yet; `None` when there is none.
    pub fn next_config_order(&self) -> Result<Option<ConfigOrder>, String> {
        let v = self.call("GET", "/config-orders/next", None)?;
        if v.is_null() || v.get("order").is_some_and(Value::is_null) {
            return Ok(None);
        }
        let order = v.get("order").cloned().unwrap_or(v);
        serde_json::from_value(order)
            .map(Some)
            .map_err(|e| format!("GET {}/config-orders/next: its answer: {e}", super::PREFIX))
    }

    /// What an order ended in.
    pub fn config_order_done(&self, id: &str, outcome: &OrderOutcome) -> Result<(), String> {
        let body = serde_json::to_value(outcome).map_err(|e| e.to_string())?;
        self.call("PUT", &format!("/config-orders/{id}"), Some(&body))
            .map(|_| ())
    }
}
