//! A critical volume of a role's service, backed up on the role's own
//! machines (decision 0020): the master never copies it (its service runs
//! there, not here). The agent asks the core (`POST
//! /updater/v1/modules/{module}/role-backups`, under the master's backup
//! id), the core hands the request to each approved machine of the role,
//! and the agent reads where it stands (`GET …/role-backups/{id}`). Once
//! every module's is checked, the master's `modules.json` lists each
//! machine's dump by id, machine and SHA-256; a restore is a person's
//! command on that machine (`qd-node restore <module> <id>`).

use module_manifest::{Backup, Manifest};
use serde::{Deserialize, Serialize};
use updater::engine::{Replica, RoleBackup};

use crate::host::{Api, Compose, Features};

/// A volume the core asks a role's machines to dump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoleVolume {
    pub role: String,
    pub service: String,
    pub path: String,
    pub volume: String,
}

/// One machine's report, as the core answers it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MachineDump {
    pub name: String,
    /// `pending`, `checked` or `failed`.
    pub state: String,
    #[serde(default)]
    pub volumes: Vec<DumpedVolume>,
    #[serde(default)]
    pub error: Option<String>,
}

/// A volume a machine dumped and read back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DumpedVolume {
    pub volume: String,
    pub bytes: u64,
    pub sha256: String,
}

/// The core's answer to `GET …/role-backups/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RoleBackupAnswer {
    /// `pending`, `checked` or `failed`.
    pub state: String,
    #[serde(default)]
    pub machines: Vec<MachineDump>,
    #[serde(default)]
    pub error: Option<String>,
}

/// A machine's dump of a module's volume, as `modules.json` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolePiece {
    pub module: String,
    pub machine: String,
    pub id: String,
    pub volume: String,
    pub bytes: u64,
    pub sha256: String,
}

/// The volumes of `manifest`'s roles to dump: a critical one backed up by
/// dumping, or by a replica that has none (in `dump`), once per role that
/// runs its service.
pub fn volumes_of(manifest: &Manifest, dump: &[Replica]) -> Vec<RoleVolume> {
    manifest
        .role_volumes()
        .filter(|(_, v)| match v.backup() {
            Backup::Dump => true,
            Backup::Replica => dump
                .iter()
                .any(|r| r.module == manifest.name && r.volume == v.name),
        })
        .map(|(r, v)| RoleVolume {
            role: r.name.clone(),
            service: v.service.clone(),
            path: v.path.clone(),
            volume: v.name.clone(),
        })
        .collect()
}

/// Ask the core for every installed module's role volumes under `id` and
/// say where they stand, with the machines' dumps once all are checked.
pub fn ask(
    compose: &dyn Compose,
    api: &dyn Api,
    id: &str,
    dump: &[Replica],
) -> Result<(RoleBackup, Vec<RolePiece>), String> {
    let installed = compose.installed()?;
    let mut asked = Vec::new();
    for module in installed.modules.keys() {
        let Some(manifest) = compose.manifest(module)? else {
            continue;
        };
        let volumes = volumes_of(&manifest, dump);
        if !volumes.is_empty() {
            asked.push((module.clone(), volumes));
        }
    }
    if asked.is_empty() {
        return Ok((RoleBackup::NotNeeded, Vec::new()));
    }
    let supported = api.features()?.has(Features::ROLE_BACKUPS);
    let request = |m: &str, v: &[RoleVolume]| api.request_role_backup(m, id, v);
    collect(&asked, id, supported, request, |m| api.role_backup(m, id))
}

/// Where the role backups of `asked` stand: each module asked (the same id
/// again is the same request), then read.
fn collect(
    asked: &[(String, Vec<RoleVolume>)],
    id: &str,
    supported: bool,
    request: impl Fn(&str, &[RoleVolume]) -> Result<(), String>,
    read: impl Fn(&str) -> Result<RoleBackupAnswer, String>,
) -> Result<(RoleBackup, Vec<RolePiece>), String> {
    if !supported {
        let why = "government-data does not back up a role's volume on its machines yet";
        return Ok((RoleBackup::Failed(why.into()), Vec::new()));
    }
    let mut pieces = Vec::new();
    let mut pending = false;
    for (module, volumes) in asked {
        request(module, volumes)?;
        let answer = read(module)?;
        match answer.state.as_str() {
            "checked" => pieces.extend(pieces_of(module, id, &answer)),
            "failed" => return Ok((RoleBackup::Failed(why_failed(module, &answer)), Vec::new())),
            _ => pending = true,
        }
    }
    Ok(if pending {
        (RoleBackup::Pending, Vec::new())
    } else {
        (RoleBackup::Checked, pieces)
    })
}

fn pieces_of(module: &str, id: &str, answer: &RoleBackupAnswer) -> Vec<RolePiece> {
    let mut pieces = Vec::new();
    for m in &answer.machines {
        for v in &m.volumes {
            pieces.push(RolePiece {
                module: module.into(),
                machine: m.name.clone(),
                id: id.into(),
                volume: v.volume.clone(),
                bytes: v.bytes,
                sha256: v.sha256.clone(),
            });
        }
    }
    pieces
}

/// "lake-rustfs on lake-1: not enough free space", or the core's reason.
fn why_failed(module: &str, answer: &RoleBackupAnswer) -> String {
    let machine = answer.machines.iter().find(|m| m.state == "failed");
    match (machine, &answer.error) {
        (Some(m), _) => format!(
            "{module} on {}: {}",
            m.name,
            m.error.as_deref().unwrap_or("its dump failed")
        ),
        (None, Some(why)) => format!("{module}: {why}"),
        (None, None) => format!("{module}: its role backup failed"),
    }
}

#[cfg(test)]
#[path = "role_backups_tests.rs"]
mod tests;
