//! A module's route on the web entry point, how it is signed in to, and its
//! entry in the core's apps menu (decision 0002, the amendment to steps 3,
//! 7 and 9).
//!
//! ```yaml
//! route:
//!   path: /docs          # one segment, not one the core uses
//!   service: web         # a service of the module's compose
//!   port: 8080
//!   via: gate            # optional: the service runs on a role machine
//!   s3: true             # optional: signed S3 requests on any path too
//! auth: forward          # forward | oidc
//! menu:
//!   label: { en: User guide, es: Guía de usuario }
//!   path: { en: /docs/, es: /docs/es/ }      # default: route.path + "/"
//!   icon: icon.svg       # optional: an SVG of the package (decision 0022)
//!   frame: { … }         # optional: how it follows the shell (`crate::Frame`)
//! ```

use serde::{Deserialize, Serialize};

use crate::ManifestError;

/// The path segments the core serves itself: no module may take them.
pub const RESERVED_ROUTE_SEGMENTS: &[&str] = &[
    "api",
    "auth",
    "login",
    "apps",
    "internal",
    "modules",
    "assets",
    ".well-known",
];

/// The longest menu label.
const MAX_LABEL: usize = 80;
/// The longest path.
const MAX_PATH: usize = 200;

/// Where the module is served to people: Traefik's `websecure` routes
/// `path` and everything under it to `service` on `port`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Route {
    /// `/` and one segment (`/docs`).
    pub path: String,
    pub service: String,
    pub port: u16,
    /// How the core's Traefik reaches `service`; left out, on the master's
    /// network (decision 0009, amendment of 2026-11-30).
    #[serde(default)]
    pub via: Option<Via>,
    /// Whether the service also answers the S3 API on the site's host: a
    /// request signed with AWS Signature Version 4 (its `Authorization`
    /// header, or a presigned URL's `X-Amz-Algorithm`) goes to `service`
    /// whatever its path, as an S3 client in the browser sends `GET /` and
    /// `/<bucket>/…` (a lake's console).
    #[serde(default)]
    pub s3: bool,
}

/// How a route reaches a service that does not run on the master.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    /// Through the gate of a machine of the module's role that runs
    /// `service`: `https://<its address>:<port>`, verified under the
    /// machine's name against the installation's CA, the master's machine
    /// certificate presented.
    Gate,
}

impl Route {
    /// Whether it reaches its service through a role machine's gate.
    pub fn via_gate(&self) -> bool {
        self.via == Some(Via::Gate)
    }
}

/// How a person gets through the module's route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    /// The core checks the session before Traefik passes each request (a
    /// static site that does not sign in itself).
    Forward,
    /// The module signs in with the core's OIDC itself.
    Oidc,
}

/// A text in each language the web speaks.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct InLanguages {
    pub en: String,
    pub es: String,
}

/// What a menu entry requires: one action, or any of several (BI's:
/// whoever may see results, author or administer it).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum MenuRequires {
    One(String),
    AnyOf(Vec<String>),
}

impl MenuRequires {
    /// Its actions; holding one is enough.
    pub fn actions(&self) -> &[String] {
        match self {
            Self::One(action) => std::slice::from_ref(action),
            Self::AnyOf(actions) => actions,
        }
    }
}

/// The module's entry in the core's apps menu.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Menu {
    pub label: InLanguages,
    /// The page it opens, under the route; `route.path` + `/` without it.
    #[serde(default)]
    pub path: Option<InLanguages>,
    /// What a person must hold to see it (decision 0009): one action, or a
    /// list of which any will do. It hides the link only, it is not access
    /// control.
    #[serde(default)]
    pub requires: Option<MenuRequires>,
    /// Its icon: an SVG file of the package, by its path in it (decision
    /// 0022); the agent checks its content when it reads it.
    #[serde(default)]
    pub icon: Option<String>,
    /// How its app follows the shell's theme and language (decision 0094
    /// of the core).
    #[serde(default)]
    pub frame: Option<crate::Frame>,
    /// The page whoever holds none but these actions lands on instead of
    /// the platform's home (quality decision 0112). Needs a core with the
    /// feature `menu-landing`.
    #[serde(default)]
    pub landing: Option<crate::labels::Landing>,
}

impl Menu {
    /// The page it opens in each language.
    pub fn paths(&self, route: &Route) -> InLanguages {
        self.path.clone().unwrap_or_else(|| InLanguages {
            en: format!("{}/", route.path),
            es: format!("{}/", route.path),
        })
    }
}

fn invalid(why: String) -> ManifestError {
    ManifestError::Invalid(why)
}

/// `route`, `auth` and `menu` together: `auth` and `menu` need `route`.
pub(crate) fn validate(
    route: Option<&Route>,
    auth: Option<Auth>,
    menu: Option<&Menu>,
) -> Result<(), ManifestError> {
    let Some(route) = route else {
        if auth.is_some() || menu.is_some() {
            return Err(invalid("auth and menu need a route".into()));
        }
        return Ok(());
    };
    validate_route(route)?;
    if let Some(menu) = menu {
        validate_menu(menu, route)?;
    }
    Ok(())
}

fn validate_route(route: &Route) -> Result<(), ManifestError> {
    let segment = route.path.strip_prefix('/').unwrap_or("");
    let ok = !segment.is_empty()
        && route.path.len() <= MAX_PATH
        && segment
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !ok {
        return Err(invalid(format!(
            "route.path {:?}: '/' and one segment of lowercase letters, digits or '-'",
            route.path
        )));
    }
    if RESERVED_ROUTE_SEGMENTS.contains(&segment) {
        return Err(invalid(format!(
            "route.path {:?} is the core's",
            route.path
        )));
    }
    crate::validate::check_service("route.service", &route.service)?;
    if route.port == 0 {
        return Err(invalid("route.port: 1 to 65535".into()));
    }
    Ok(())
}

/// A route `via: gate` needs a `topology` role that runs its service: the
/// first such role is the one whose machine it reaches.
pub(crate) fn validate_via(
    route: Option<&Route>,
    topology: Option<&crate::Topology>,
) -> Result<(), ManifestError> {
    let Some(route) = route.filter(|r| r.via_gate()) else {
        return Ok(());
    };
    if gate_role(route, topology).is_none() {
        return Err(invalid(format!(
            "route.via gate: no topology role runs the service {:?}",
            route.service
        )));
    }
    Ok(())
}

/// The role whose machine a `via: gate` route reaches: the first in
/// `topology` that runs its service.
pub fn gate_role<'a>(
    route: &Route,
    topology: Option<&'a crate::Topology>,
) -> Option<&'a crate::Role> {
    topology?
        .roles
        .iter()
        .find(|r| r.services.iter().any(|s| s == &route.service))
}

fn validate_menu(menu: &Menu, route: &Route) -> Result<(), ManifestError> {
    for label in [&menu.label.en, &menu.label.es] {
        let l = label.trim();
        if l.is_empty() || l.chars().count() > MAX_LABEL || l.chars().any(char::is_control) {
            return Err(invalid(format!(
                "menu.label {label:?}: 1 to {MAX_LABEL} printable characters"
            )));
        }
    }
    let paths = menu.paths(route);
    for path in [&paths.en, &paths.es] {
        if !under(path, &route.path) {
            return Err(invalid(format!(
                "menu.path {path:?} is not under the route {:?}",
                route.path
            )));
        }
    }
    if let Some(icon) = &menu.icon {
        if !is_icon_path(icon) {
            return Err(invalid(format!(
                "menu.icon {icon:?}: a relative path of the package ending in .svg"
            )));
        }
    }
    if let Some(frame) = &menu.frame {
        crate::frame::validate(frame)?;
    }
    if let Some(landing) = &menu.landing {
        crate::labels::validate_landing(landing, &route.path)?;
    }
    Ok(())
}

/// A relative path inside the package to an `.svg` file: no leading `/`,
/// no empty, `.` or `..` segment.
fn is_icon_path(path: &str) -> bool {
    path.len() <= MAX_PATH
        && path.ends_with(".svg")
        && path
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..")
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
}

/// The route itself or a path under it, with no query, fragment, `..`, `.`
/// or empty segment (only the last may be empty: a trailing `/`).
pub(crate) fn under(path: &str, route: &str) -> bool {
    let rest = match path.strip_prefix(route) {
        Some("") => return true,
        Some(rest) => rest,
        None => return false,
    };
    let Some(rest) = rest.strip_prefix('/') else {
        return false;
    };
    let segments: Vec<&str> = rest.split('/').collect();
    let last = segments.len() - 1;
    path.len() <= MAX_PATH
        && segments
            .iter()
            .enumerate()
            .all(|(i, s)| (i == last || !s.is_empty()) && *s != "." && *s != "..")
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
}
