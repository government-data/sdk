//! The installation's agent (decision 0003): it runs the update engine
//! (`updater`) with the real [`host::AgentHost`], made of one adapter per concern, reading
//! its settings ([`config`]) and keeping its files at the installation's
//! [`paths`].
//!
//! Installations pull: the agent opens no port; it reads the signed index
//! and pulls what a version names.

pub mod api;
pub mod aws;
pub mod check;
pub mod code;
pub mod command;
pub mod compose;
pub mod config;
pub mod config_kit;
pub mod configuration;
pub mod credentials;
pub mod doctor;
pub mod enrol;
pub mod enrol_renew;
pub mod enrol_service;
#[cfg(test)]
mod fake_exec;
pub mod gate_routes;
pub mod host;
pub mod host_ports;
pub mod install;
pub mod install_output;
pub mod installation_files;
pub mod installed_module;
pub mod lake_pools;
pub mod lake_room;
pub mod lake_tiebreaker;
pub mod log_tail;
pub mod machine_clock;
pub mod machine_copies;
pub mod manifests;
pub mod menu_icon;
pub mod module_data;
pub mod module_database;
pub mod module_events;
pub mod module_hosts;
pub mod module_mail;
pub mod module_roles;
pub mod module_secrets;
pub mod module_timezone;
pub mod modules;
pub mod offsite;
pub mod origin;
pub mod package_archive;
pub mod package_files;
pub mod paths;
pub mod pg_major;
pub mod postgres;
pub mod registry;
pub mod renew_all;
pub mod replicas;
pub mod restore;
pub mod role_backups;
pub mod role_files;
pub mod role_secrets;
pub mod root;
pub mod route_site;
pub mod routes;
pub mod self_update;
pub mod service;
pub mod source;
pub mod start_order;
pub mod status;
pub mod token;
pub mod update;

/// The core's own module: the installation itself, never removed, never
/// provisioned a machine copy, and started before every other module.
pub const CORE: &str = "core";
