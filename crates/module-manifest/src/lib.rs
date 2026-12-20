//! A module's manifest, `module.yaml` (decision 0002).
//!
//! A module declares what it provides and requires as **capabilities**
//! (a name, a version and the protocols it promises), how its health is
//! checked beyond its Compose healthchecks, and what its data is, so a
//! backup covers what is critical, and where the core asks what work it
//! runs before an update (`drain`), and where people reach it: its route,
//! how they sign in to it and its menu entry. [`Manifest::parse`] reads and validates
//! one; [`unmet`] says whether installed modules meet a module's
//! requirements, and [`lost_on_removal`] which modules would lose a
//! required capability if one were removed.
//!
//! What a module gets at `module add` (decision 0009): its OIDC clients,
//! its secret files,
//! the databases the agent creates, a menu entry that depends on an
//! action, and its own actions and managed policies.
//!
//! Its machine roles (`topology`, decision 0013): the services each role
//! runs on a joined machine and how those machines are updated.
//!
//! Its stores in the lake, the services every machine runs and its hosts
//! of the internal domain (decision 0019).
//!
//! Its events (`provides.events`, `consumes.events`, decision 0017): the
//! topics it publishes with their schema files, and the topics it reads.
//!
//! The part of an entity's configuration release it imports
//! (`configuration`, quality-sdk decision 0024): its dashboards.
//!
//! Pure: it reads text and answers values. Reading `module.yaml`, backing
//! up and checking health belong to the agent.

mod bar;
mod checks;
mod configuration;
mod data;
mod endpoint;
mod error;
mod events;
mod frame;
mod internal_hosts;
mod labels;
mod model;
mod oidc;
mod permissions;
mod route;
mod secrets;
mod settings;
mod stores;
mod topology;
mod validate;

pub use bar::{check_selector, Bar, BAR_ROOM, MAX_BAR_HIDE, MAX_SELECTOR};
pub use checks::{
    core_unmet, core_unmet_in_release, lost_on_removal, skewed, unmet, Loss, Unmet, Why, CORE,
};
pub use configuration::{Configuration, CATALOG, CONSUMABLE};
pub use endpoint::{expand as expand_endpoint, Endpoint, CORE_PLACEHOLDER, ENDPOINT};
pub use error::ManifestError;
pub use events::{
    ConsumedEvent, Consumes, ProvidedEvent, CORE_TOPIC_PREFIX, MAX_EVENTS, MAX_TOPIC_LEN,
};
pub use frame::{Follow, Frame, Method, Request, CORE_STORAGE_KEYS, MAX_FRAME_STORAGE};
pub use internal_hosts::{InternalHost, MAX_INTERNAL_HOSTS};
pub use labels::{Labels, Landing, MAX_LABELS, MAX_LANDING_ACTIONS, MAX_WORD};
pub use model::{
    Backup, Check, ConsumerHold, Data, Database, Drain, Health, Key, Manifest, PostgresServer,
    ProvidedCapability, ProviderHold, Provides, Removal, RequiredCapability, Requires, Volume,
    CHECK_TIMEOUT_SECS, MAX_CHECK_TIMEOUT_SECS,
};
pub use oidc::{
    Oidc, OidcMachine, OidcPeople, RoleClaim, TokenAlg, MAX_MACHINE_AUDIENCES, MAX_OIDC_PATHS,
    MAX_ROLE_VALUES, RESERVED_CLAIMS,
};
pub use permissions::{Action, Permissions, Policy};
pub use route::{
    gate_role, Auth, InLanguages, Menu, MenuRequires, Route, Via, RESERVED_ROUTE_SEGMENTS,
};
pub use secrets::{
    database_prefix, GeneratedSecret, SecretContent, SecretKind, Secrets, DATABASE_PASSWORD,
    ISSUED_SECRETS, MAX_CREATED_DATABASES, OIDC_MACHINE_SECRET, OIDC_PEOPLE_SECRET, SECRET_BYTES,
};
pub use settings::{MAIL, SETTINGS, TIMEZONE};
pub use stores::{
    store_bucket, store_secrets, MAX_STORES, MAX_STORE_NAME, STORES_CAPABILITY,
    STORE_BUCKET_PREFIX, STORE_SECRET_PREFIX,
};
pub use topology::{
    EveryMachine, Role, RoleSecret, SharedSecret, Strategy, Topology, MAX_ROLES, MAX_ROLE_SECRETS,
    MAX_ROLE_SERVICES, RESERVED_ROLES,
};
pub use validate::RESERVED_MODULE_NAMES;

/// The first agent version that reads what a module gets at `module add`
/// (decision 0009); an older agent refuses those keys.
pub const MODULE_ADD_AGENT: &str = "0.2.0";

/// The agent version a written `data.volumes[].backup` needs (decision
/// 0002): 0.3.0 first read the key, `dump` or `replica`, and refused every
/// update of a volume with no replica; this one dumps it and goes ahead
/// (decision 0012), so `qsdk publish` warns before such a package reaches
/// an agent that would refuse.
pub const REPLICA_BACKUP_AGENT: &str = "0.5.0";

/// The first agent version that reads `secrets.generate[].kind` (decision
/// 0012 step 2): an older agent refuses the key.
pub const SECRET_KIND_AGENT: &str = "0.4.0";

/// The first agent version that tells the core a module's `topology`
/// roles with their images and files (decision 0013): 0.7.0 told the
/// images only, and an older one tells none, so the role's machines would
/// get nothing or not all they run.
pub const ROLES_AGENT: &str = "0.8.0";

/// The first agent version that reads `health.oneshot` and takes a one-shot
/// service's container that exited with code 0 as healthy (decision 0002,
/// amended 2026-11-25): an older agent refuses the key.
pub const ONESHOT_AGENT: &str = "0.9.0";

/// The first agent version that reads `oidc.machine.audiences` and sends
/// the module's `requires` with its machine client (decision 0009, rulings
/// 30 and 47): an older agent refuses the key.
pub const MACHINE_AUDIENCES_AGENT: &str = "0.10.0";

/// The first agent version that reads `topology.roles[].secrets` and hands
/// those secrets, with the role's `IMAGE_*` values, to the core for the
/// role's machines (decision 0013, ruling 44): an older agent refuses the
/// key.
pub const ROLE_SECRETS_AGENT: &str = "0.11.0";

/// The first agent version that reads `removal` and asks the core before
/// a module is removed or purged (decision 0015): an older agent refuses
/// the key.
pub const REMOVAL_AGENT: &str = "0.12.0";

/// The first agent version that reads `provides.events` and
/// `consumes.events` and tells them to the core (decision 0017): an older
/// one accepts the keys but tells none, so the core would refuse the
/// module's events.
pub const EVENTS_AGENT: &str = "0.13.0";

/// The first agent version that reads `topology.roles[].secrets[].from`
/// and hands a role the secret of the capability's provider (ruling 96):
/// an older agent refuses the key.
pub const ROLE_SECRETS_FROM_AGENT: &str = "0.14.0";

/// The first agent version that tells the core each role's uid, the
/// manifest's `secrets.uid` (decision 0013, ruling C1): with an older one a
/// role's machine gives its secrets and its copy of the machine's
/// certificate to root, which the module's containers cannot read.
pub const ROLE_UID_AGENT: &str = "0.21.0";

/// The first agent version that writes a provided capability's `endpoint`
/// into its consumers' `.env` as `QD_CAP_<NAME>_*` (decision 0009, amended
/// 2026-11-30): an older one writes none, so a consumer's compose would
/// miss its provider's address.
pub const ENDPOINT_AGENT: &str = "0.21.3";

/// The first agent version that issues a module's lake store keys, sends
/// them to the core and writes `QD_LAKE_GATE` and `QD_LAKE_STORE_*`
/// (decision 0019 point 4): an older agent refuses `stores` or, from 0.22.0
/// on, reads it without making the stores.
pub const STORES_AGENT: &str = "0.23.0";

/// The first agent version that tells the core `topology.every_machine`
/// (decision 0019 point 5): an older agent refuses the key.
pub const EVERY_MACHINE_AGENT: &str = "0.22.0";

/// The first agent version that writes `internal_hosts` as TCP routers in
/// the module's route file (decision 0019 point 6): an older agent refuses
/// the key.
pub const INTERNAL_HOSTS_AGENT: &str = "0.22.0";

/// The first agent version that has a critical volume of a role's service
/// dumped on the role's own machines, through the core (decision 0020):
/// an older one copies it on the master, where the service does not run,
/// and the update's backup fails.
pub const ROLE_BACKUP_AGENT: &str = "0.24.0";

/// The first agent version that reads `route.via` and writes a route to a
/// role machine's gate (decision 0009, amendment of 2026-11-30): an older
/// agent refuses the key.
pub const ROUTE_VIA_AGENT: &str = "0.21.4";
