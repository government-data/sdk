//! How a module's app follows the shell's theme and language (decision
//! 0094 of the core, amendment of 2026-12-01): `menu.frame`.
//!
//! ```yaml
//! menu:
//!   label: { en: Dashboards, es: Tableros }
//!   frame:
//!     theme:
//!       values: { light: default, dark: dark }   # the shell's to the module's
//!       storage: { theme-mode: "{theme}" }       # localStorage of this origin
//!       reload: false
//!     lang:
//!       values: { es: es-ES, en: en-US }
//!       request:                                 # one same-origin call
//!         method: PATCH                          # GET, PUT, PATCH or POST
//!         path: api/user/preferences             # under the module's route
//!         body: { language: "{lang}" }
//!       reload: true
//!     bar: { selector: header, room: 10 }        # `crate::Bar`
//!     transient: [timezone]                      # query parameters left out
//! ```

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ManifestError;

/// The most `storage` keys of one preference.
pub const MAX_FRAME_STORAGE: usize = 4;
/// The longest `storage` key.
const MAX_KEY: usize = 64;
/// The longest value, template or path.
const MAX_TEXT: usize = 200;
/// The `storage` keys the core owns: a module may read them, not declare
/// them (and any key that starts with `qd.`).
pub const CORE_STORAGE_KEYS: &[&str] = &["starlight-theme", "orq.lang"];
/// The most `transient` query parameters.
const MAX_FRAME_TRANSIENT: usize = 8;

/// How the module's app follows the shell, per preference.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Frame {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<Follow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<Follow>,
    /// The app's own top bar, which carries the shell's avatar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar: Option<crate::Bar>,
    /// Query parameters of the app's pages that the shell's address leaves
    /// out, and a frame opened from that address too: a reload, a link or a
    /// bookmark opens the page without them (Grafana's `timezone`, which
    /// would pin the zone the page had and hide the platform's).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transient: Vec<String>,
}

/// How one preference reaches the app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Follow {
    /// The shell's value (`light`/`dark`, `es`/`en`) to the module's; a
    /// value left out goes as the shell's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
    /// localStorage keys of this origin and their template.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub storage: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Request>,
    /// Whether the frame reloads after a change.
    #[serde(default)]
    pub reload: bool,
}

/// One same-origin call under the module's route.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Request {
    pub method: Method,
    /// Relative to the module's route (`api/user/preferences`).
    pub path: String,
    /// A flat JSON object of templates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<BTreeMap<String, String>>,
}

/// The methods a frame's request may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum Method {
    #[serde(rename = "GET")]
    Get,
    #[serde(rename = "PUT")]
    Put,
    #[serde(rename = "PATCH")]
    Patch,
    #[serde(rename = "POST")]
    Post,
}

fn invalid(why: String) -> ManifestError {
    ManifestError::Invalid(why)
}

/// `menu.frame`'s rules.
pub(crate) fn validate(frame: &Frame) -> Result<(), ManifestError> {
    if let Some(theme) = &frame.theme {
        validate_follow("menu.frame.theme", "theme", &["light", "dark"], theme)?;
    }
    if let Some(lang) = &frame.lang {
        validate_follow("menu.frame.lang", "lang", &["es", "en"], lang)?;
    }
    if let Some(bar) = &frame.bar {
        crate::bar::validate(bar)?;
    }
    if frame.transient.len() > MAX_FRAME_TRANSIENT {
        return Err(invalid(format!(
            "menu.frame.transient: at most {MAX_FRAME_TRANSIENT} parameters"
        )));
    }
    for name in &frame.transient {
        let shape = (1..=MAX_KEY).contains(&name.len())
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
        if !shape {
            return Err(invalid(format!(
                "menu.frame.transient {name:?}: 1 to {MAX_KEY} of letters, digits, '_', '.' or '-'"
            )));
        }
    }
    Ok(())
}

fn validate_follow(
    at: &str,
    placeholder: &str,
    shell: &[&str],
    follow: &Follow,
) -> Result<(), ManifestError> {
    for (from, to) in &follow.values {
        if !shell.contains(&from.as_str()) {
            return Err(invalid(format!(
                "{at}.values {from:?}: one of {}",
                shell.join(", ")
            )));
        }
        if !is_text(to) {
            return Err(invalid(format!(
                "{at}.values.{from} {to:?}: 1 to {MAX_TEXT} printable characters"
            )));
        }
    }
    if follow.storage.len() > MAX_FRAME_STORAGE {
        return Err(invalid(format!(
            "{at}.storage: at most {MAX_FRAME_STORAGE} keys"
        )));
    }
    for (key, template) in &follow.storage {
        check_key(at, key)?;
        check_template(&format!("{at}.storage.{key}"), placeholder, template)?;
    }
    if let Some(request) = &follow.request {
        check_path(at, placeholder, &request.path)?;
        for (key, template) in request.body.iter().flatten() {
            if !is_text(key) {
                return Err(invalid(format!(
                    "{at}.request.body {key:?}: 1 to {MAX_TEXT} printable characters"
                )));
            }
            check_template(&format!("{at}.request.body.{key}"), placeholder, template)?;
        }
    }
    Ok(())
}

fn check_key(at: &str, key: &str) -> Result<(), ManifestError> {
    let shape = (1..=MAX_KEY).contains(&key.len())
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'));
    if !shape {
        return Err(invalid(format!(
            "{at}.storage {key:?}: 1 to {MAX_KEY} of letters, digits, '_', '.', ':' or '-'"
        )));
    }
    if CORE_STORAGE_KEYS.contains(&key) || key.starts_with("qd.") {
        return Err(invalid(format!("{at}.storage {key:?} is the core's")));
    }
    Ok(())
}

/// 1 to [`MAX_TEXT`] characters, none a control one.
fn is_text(text: &str) -> bool {
    !text.is_empty() && text.chars().count() <= MAX_TEXT && !text.chars().any(char::is_control)
}

/// A template takes `{<placeholder>}` and no other `{` or `}`.
fn check_template(at: &str, placeholder: &str, template: &str) -> Result<(), ManifestError> {
    let rest = template.replace(&format!("{{{placeholder}}}"), "");
    if template.chars().count() > MAX_TEXT
        || template.chars().any(char::is_control)
        || rest.contains(['{', '}'])
    {
        return Err(invalid(format!(
            "{at} {template:?}: up to {MAX_TEXT} printable characters, \
             with no placeholder but {{{placeholder}}}"
        )));
    }
    Ok(())
}

/// A path relative to the module's route: no leading `/`, no scheme, no
/// `..` segment, `//` or `\`, and only `{<placeholder>}` as a placeholder.
fn check_path(at: &str, placeholder: &str, path: &str) -> Result<(), ManifestError> {
    let at = format!("{at}.request.path");
    check_template(&at, placeholder, path)?;
    let chars = path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-._~/?=&+,{}".contains(c));
    let segments = path.split(['/', '?']).all(|s| s != "..");
    if path.is_empty() || path.starts_with('/') || path.contains("//") || !chars || !segments {
        return Err(invalid(format!(
            "{at} {path:?}: a path relative to the module's route (no leading '/', \
             scheme, '..', '//' or '\\')"
        )));
    }
    Ok(())
}
