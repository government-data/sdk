//! What the agent tells government-data of each installed module (`PUT
//! /updater/v1/modules`, decision 0003), and what the core understands of
//! it (`features`, decision 0009).

use std::collections::BTreeSet;

use module_manifest::{Frame, Landing, Manifest, MenuRequires, Permissions};
use serde::Serialize;

/// What a core understands beyond the first `updater/v1` calls (decision
/// 0009, point 6); a core that names none has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Features(pub BTreeSet<String>);

impl Features {
    /// `PUT …/modules/{module}/clients` and `…/clients/disable`.
    pub const MODULE_CLIENTS: &'static str = "module-clients";
    /// `menu.requires` in `PUT /updater/v1/modules`, checked by the apps
    /// menu.
    pub const MENU_REQUIRES: &'static str = "menu-requires";
    /// `menu.requires` as a list, any of whose actions shows the entry.
    pub const MENU_REQUIRES_ANY: &'static str = "menu-requires-any";
    /// `permissions` in `PUT /updater/v1/modules`.
    pub const MODULE_PERMISSIONS: &'static str = "module-permissions";
    /// `POST /updater/v1/audit`.
    pub const AGENT_AUDIT: &'static str = "agent-audit";
    /// `PUT /updater/v1/registry` (decision 0013).
    pub const REGISTRY_CREDENTIALS: &'static str = "registry-credentials";
    /// `events` in `PUT /updater/v1/modules` and the events routes
    /// (decision 0017).
    pub const MODULE_EVENTS: &'static str = "module-events";
    /// `PUT /updater/v1/modules/{module}/role-secrets` (decision 0013,
    /// ruling 44).
    pub const ROLE_SECRETS: &'static str = "role-secrets";
    /// `GET /updater/v1/removal/{module}` (decision 0015).
    pub const MODULE_REMOVAL: &'static str = "module-removal";
    /// `PUT /updater/v1/modules/{module}/lake-stores` (decision 0019).
    pub const LAKE_STORES: &'static str = "lake-stores";
    /// `GET /updater/v1/lake` (decision 0019, Open 1).
    pub const LAKE_VALUES: &'static str = "lake-values";
    /// `POST /updater/v1/modules/{module}/role-backups` and `GET
    /// …/role-backups/{id}` (decision 0020).
    pub const ROLE_BACKUPS: &'static str = "role-backups";
    /// `GET /updater/v1/machines` (decision 0013, amendment of 2026-11-30).
    pub const MACHINE_HOSTS: &'static str = "machine-hosts";
    /// `GET /updater/v1/mail` (core decision 0072, amended 2026-12-08).
    pub const MODULE_MAIL: &'static str = "module-mail";
    /// `GET /updater/v1/platform`: the platform's time zone.
    pub const MODULE_TIMEZONE: &'static str = "module-timezone";
    /// `GET /updater/v1/machines/rollout`: whether each joined machine runs
    /// the installed version (gap 5 of the update tests).
    pub const ROLE_ROLLOUT: &'static str = "role-rollout";
    /// `menu.landing` in `PUT /updater/v1/modules` (quality decision 0112).
    pub const MENU_LANDING: &'static str = "menu-landing";
    /// `permissions.labels` in `PUT /updater/v1/modules` (quality decision
    /// 0112): words in the permissions' texts.
    pub const MODULE_LABELS: &'static str = "module-labels";
    /// `GET /updater/v1/config-orders/next` and `PUT …/{id}` (core
    /// decision 0114): a configuration release or a seed asked from
    /// Settings, taken by the agent.
    pub const CONFIG_ORDERS: &'static str = "config-orders";

    pub fn has(&self, feature: &str) -> bool {
        self.0.contains(feature)
    }
}

/// An installed module as `PUT /updater/v1/modules` names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledModule {
    pub name: String,
    pub version: String,
    /// Its manifest's `drain.path`, which the module serves on its route of
    /// the `internal` entry point (`null`: no work to drain).
    pub drain_path: Option<String>,
    /// Its manifest's `removal.path` (decision 0015), left out when none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removal_path: Option<String>,
    /// Its route's path on the web entry point (`null`: no route).
    pub route_path: Option<String>,
    /// Its entry in the core's apps menu (`null`: none).
    pub menu: Option<ModuleMenu>,
    /// Its actions and managed policies, to a core that has
    /// `module-permissions` only (absent otherwise).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Permissions>,
    /// The capabilities it provides, by name: how the core tells which
    /// module's data it replicates without naming the module (absent:
    /// none; an older core ignores it).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,
    /// Its machine roles and the images each gets (decision 0013; absent:
    /// none; an older core ignores it). Set by the host, which reads the
    /// module's `compose.yml`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<crate::module_roles::ModuleRole>,
    /// Every role its manifest's `topology` declares, told in `roles` or
    /// not (`every-machine` for its `every_machine` one; absent: none; an
    /// older core ignores it). A role declared and not told is one the
    /// core withholds: a joined machine of it keeps the module running
    /// rather than remove it (an update whose package lacked a mounted
    /// folder had the lake removed from its machine, 2026-12-24).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub declared_roles: Vec<String>,
    /// The topics it provides, with their schemas, and consumes (decision
    /// 0017; absent: none; a core without `module-events` ignores it). Set
    /// by the host, which reads the schemas from the package.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events: Option<crate::module_events::ModuleEvents>,
    /// Its hosts of the internal domain (decision 0019 point 6; absent:
    /// none; an older core ignores it, and the route file still has them).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub internal_hosts: Vec<InternalHost>,
    /// The capabilities it provides with their versions and properties
    /// (decision 0019 point 6: where the core reads the machines' series;
    /// absent: none).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<Capability>,
}

/// One of a module's `internal_hosts`, as the core is told it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InternalHost {
    pub prefix: String,
    pub service: String,
    pub port: u16,
}

/// A capability a module provides, as the core is told it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Capability {
    pub name: String,
    pub version: u32,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub properties: std::collections::BTreeMap<String, serde_json::Value>,
}

/// A module's menu entry as `PUT /updater/v1/modules` names it: its label
/// and the page it opens, in English and Spanish (decision 0002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModuleMenu {
    pub label: InLanguages,
    pub path: InLanguages,
    /// What a person must hold to see it: one action, or a list of which any
    /// will do (absent: everyone).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires: Option<MenuRequires>,
    /// Its icon, the checked SVG's text (decision 0022; absent: none). Set
    /// by the host, which reads it from the package.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// How its app follows the shell's theme and language, its manifest's
    /// `menu.frame` (decision 0094 of the core; absent: none; an older
    /// core ignores it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
    /// Who lands on which of its pages (quality decision 0112; only to a
    /// core with the feature `menu-landing`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landing: Option<Landing>,
}

/// A text in each language the web speaks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InLanguages {
    pub en: String,
    pub es: String,
}

impl InstalledModule {
    /// `name` at `version`, with what its manifest declares that `features`
    /// let the core understand.
    pub fn new(
        name: &str,
        version: &str,
        manifest: Option<&Manifest>,
        features: &Features,
    ) -> Self {
        let route = manifest.and_then(|m| m.route.as_ref());
        // A menu shown only to who holds an action goes to a core that
        // checks it, or not at all: hidden from everyone, never shown to
        // everyone (decision 0009, point 6).
        let menu = manifest
            .and_then(|m| m.menu.as_ref())
            .filter(|menu| match &menu.requires {
                None => true,
                Some(MenuRequires::One(_)) => features.has(Features::MENU_REQUIRES),
                Some(MenuRequires::AnyOf(_)) => features.has(Features::MENU_REQUIRES_ANY),
            })
            .zip(route)
            .map(|(menu, route)| {
                let path = menu.paths(route);
                ModuleMenu {
                    label: InLanguages {
                        en: menu.label.en.clone(),
                        es: menu.label.es.clone(),
                    },
                    path: InLanguages {
                        en: path.en,
                        es: path.es,
                    },
                    requires: menu.requires.clone(),
                    icon: None,
                    frame: menu.frame.clone(),
                    landing: menu
                        .landing
                        .clone()
                        .filter(|_| features.has(Features::MENU_LANDING)),
                }
            });
        Self {
            name: name.into(),
            version: version.into(),
            drain_path: manifest
                .and_then(|m| m.drain.as_ref())
                .map(|d| d.path.clone()),
            removal_path: manifest
                .and_then(|m| m.removal.as_ref())
                .map(|r| r.path.clone()),
            route_path: route.map(|r| r.path.clone()),
            menu,
            permissions: manifest
                .and_then(|m| m.permissions.clone())
                .filter(|_| features.has(Features::MODULE_PERMISSIONS))
                // A core without the words gets the texts with the
                // defaults put in, never `{{owner}}` (quality decision 0112).
                .map(|p| {
                    if features.has(Features::MODULE_LABELS) {
                        p
                    } else {
                        p.with_default_words()
                    }
                }),
            provides: manifest
                .map(|m| {
                    m.provides
                        .capabilities
                        .iter()
                        .map(|c| c.name.clone())
                        .collect()
                })
                .unwrap_or_default(),
            roles: Vec::new(),
            declared_roles: manifest
                .map(crate::module_roles::declared)
                .unwrap_or_default(),
            events: None,
            internal_hosts: manifest
                .map(|m| {
                    (m.internal_hosts.iter())
                        .map(|h| InternalHost {
                            prefix: h.prefix.clone(),
                            service: h.service.clone(),
                            port: h.port,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            capabilities: manifest
                .map(|m| {
                    (m.provides.capabilities.iter())
                        .map(|c| Capability {
                            name: c.name.clone(),
                            version: c.version,
                            properties: c.properties.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}
