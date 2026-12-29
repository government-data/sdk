//! The ports of the agent's [`crate::host::AgentHost`]: one trait per
//! concern (decision 0003), each implemented by an adapter and faked in
//! tests.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};

use module_manifest::Manifest;
use updater::engine::{CloudError, Drain, Installed, Offer, OfferedPackage, Replica, ReplicaState};
use updater::state::{Modules, Outcome, State};

use crate::installed_module::{Features, InstalledModule};
use crate::module_events::ModuleEvents;
use crate::module_roles::ModuleRole;
use updater::policy::Orders;

/// Where versions come from: the AWS side (decision 0001).
pub trait Cloud {
    fn check(&self, installed_version: &str) -> Result<Offer, CloudError>;
    fn report(&self, outcome: &Outcome);
    /// An update refused because a replica that backs up a critical volume
    /// is not in sync, reported as `replica_refused`.
    fn report_replica_refused(&self, outcome: &Outcome);
    fn download_package(&self, offer: &Offer, package: &OfferedPackage) -> Result<PathBuf, String>;
    fn pull_images(&self, offer: &Offer) -> Result<(), String>;
    /// The release's agent binary, checked (gap 6).
    fn download_agent(&self, agent: &updater::engine::OfferedAgent) -> Result<PathBuf, String> {
        Err(format!("no agent {} can be downloaded here", agent.version))
    }
}

/// The running containers.
pub trait Compose {
    /// Put `version` with its modules' images; `order` is the order its
    /// packages were put in, the order its modules start in.
    fn put_version(&self, version: &str, modules: &Modules, order: &[String])
        -> Result<(), String>;
    fn start(&self) -> Result<(), String>;
    /// `module` alone brought up as a start brings it up (the core, so the
    /// lake is put back before the others start); nothing by default.
    fn start_module(&self, _module: &str) -> Result<(), String> {
        Ok(())
    }
    /// Every module stopped: nothing connected while the database is
    /// restored.
    fn stop(&self) -> Result<(), String>;
    fn installed(&self) -> Result<Installed, String>;
    /// Every installed module's health.
    fn modules_healthy(&self) -> Result<(), String>;
    /// The installed module's manifest (none: its package has none).
    fn manifest(&self, module: &str) -> Result<Option<Manifest>, String>;
    /// The installed module's machine roles with their images (decision
    /// 0013), from its `compose.yml` and `.env`.
    fn roles(&self, _module: &str, _manifest: &Manifest) -> Vec<ModuleRole> {
        Vec::new()
    }
    /// The roles its manifest declares that [`Compose::roles`] cannot
    /// tell, each with why (a folder `compose.yml` mounts missing from the
    /// package, an image not set): their machines would get nothing of it.
    fn untold_roles(&self, _module: &str, _manifest: &Manifest) -> Vec<(String, String)> {
        Vec::new()
    }
    /// The installed module's events with their schemas (decision 0017),
    /// read from its package.
    fn events(&self, _module: &str, _manifest: &Manifest) -> Option<ModuleEvents> {
        None
    }
    /// The installed module's menu icon, checked (decision 0022), read from
    /// its package.
    fn menu_icon(&self, _module: &str, _manifest: &Manifest) -> Option<String> {
        None
    }
    /// The failing containers' last lines kept since last taken.
    fn take_failure_logs(&self) -> Vec<String> {
        Vec::new()
    }
}

/// The database: back up, check the backup, restore.
pub trait Database {
    /// The databases and the modules' critical data, and the replicated
    /// volumes in `dump` (those with no replica, decision 0012).
    fn back_up(&self, dump: &[Replica]) -> Result<PathBuf, String>;
    fn restore(&self, backup: &Path) -> Result<(), String>;
    /// The PostgreSQL major upgrade the core's put package asks for (sdk
    /// decision 0030), refused before anything stops when it cannot be
    /// done; none by default.
    fn major_plan(
        &self,
        _previous: &Modules,
        _target: &Modules,
    ) -> Result<Option<crate::pg_major::Plan>, String> {
        Ok(None)
    }
    /// That upgrade, every module stopped: what it did.
    fn upgrade_major(
        &self,
        _version: &str,
        _plan: &crate::pg_major::Plan,
    ) -> Result<String, String> {
        Err("this database does not upgrade its major".into())
    }
    /// After a version is put: the volume of the major its core declares
    /// in use (back to a kept one when an update goes back).
    fn follow_major(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// What the upgrade during the update to `version` did, for its
    /// outcome.
    fn major_note(&self, _version: &str) -> Option<String> {
        None
    }
    /// List the role's machines' dumps in the backup `id`'s `modules.json`
    /// (decision 0020); a restore leaves them to the machine.
    fn list_role_pieces(
        &self,
        _id: &str,
        _pieces: &[crate::role_backups::RolePiece],
    ) -> Result<(), String> {
        Ok(())
    }
}

/// The package files under `/opt/government-data` and `/var/lib/government-data`.
pub trait Packages {
    fn free_space(&self) -> Result<(), String>;
    fn save(&self, module: &str, version: &str) -> Result<(PathBuf, Vec<String>), String>;
    fn manifest(&self, package: &Path) -> Result<Vec<String>, String>;
    /// The `module.yaml` a downloaded package carries (none: it has none).
    fn module_manifest(&self, _package: &Path) -> Result<Option<Manifest>, String> {
        Ok(None)
    }
    fn put(&self, module: &str, package: &Path, remove: &[String]) -> Result<(), String>;
    fn install_commands(&self) -> Result<(), String>;
}

/// government-data's API, through `updater/v1`.
pub trait Api {
    /// `PUT /updater/v1/state`.
    fn put_state(&self, state: &State) -> Result<(), String>;
    /// `GET /updater/v1/orders`: approval and no request when it does not
    /// answer.
    fn orders(&self) -> Orders;
    /// `PUT /updater/v1/maintenance`.
    fn maintenance(&self, reason: Option<&str>, lasts: Duration) -> Result<(), String>;
    /// `GET /updater/v1/drain`.
    fn drain(&self, horizon: Duration) -> Result<Drain, String>;
    /// `GET /updater/v1/version`: the version of government-data that answers.
    fn version(&self) -> Result<String, String>;
    /// `PUT /updater/v1/modules`: every installed module, the whole list.
    fn put_modules(&self, modules: &[InstalledModule]) -> Result<(), String>;
    /// The `features` of `GET /updater/v1/version`: what the core
    /// understands beyond the first calls (decision 0009).
    fn features(&self) -> Result<Features, String>;
    /// `PUT /updater/v1/modules/{module}/role-secrets`: the values of its
    /// roles' declared secrets, never logged (decision 0013).
    fn put_role_secrets(
        &self,
        module: &str,
        secrets: &crate::role_secrets::RoleSecrets,
    ) -> Result<(), String>;
    /// `GET /updater/v1/modules/{module}/replica`: what the core says of
    /// the replica of the installed module's data.
    fn replica(&self, module: &str) -> Result<ReplicaState, String>;
    /// `POST /updater/v1/modules/{module}/role-backups`: the role's
    /// machines dump `volumes` under the master's backup `id` (decision
    /// 0020). An API without the call refuses.
    fn request_role_backup(
        &self,
        _module: &str,
        _id: &str,
        _volumes: &[crate::role_backups::RoleVolume],
    ) -> Result<(), String> {
        Err("this API does not back up a role's volume".into())
    }
    /// `GET /updater/v1/machines/rollout`: where each joined machine stands
    /// against the installed version. An API without the call refuses.
    fn rollout(&self) -> Result<Vec<updater::engine::Machine>, String> {
        Err("this API does not say what the joined machines run".into())
    }
    /// `GET /updater/v1/machines/rollout`'s `clock` of each joined machine
    /// with a report of the last minutes ([`crate::machine_clock`]); none
    /// from an API without it.
    fn machine_clocks(&self) -> Result<Vec<crate::machine_clock::MachineClock>, String> {
        Ok(Vec::new())
    }
    /// `GET /updater/v1/lake/drbd`'s `disks`: each lake machine's disks
    /// ([`crate::lake_room`]); none from an API without them.
    fn lake_disks(&self) -> Result<Vec<crate::lake_room::LakeDisk>, String> {
        Ok(Vec::new())
    }
    /// `GET /updater/v1/lake/drbd`'s move and pools ([`crate::lake_pools`]);
    /// nothing from an API without them.
    fn lake_pools(&self) -> Result<crate::lake_pools::LakePools, String> {
        Ok(crate::lake_pools::LakePools::default())
    }
    /// `GET /updater/v1/lake/drbd`'s `rollback_point`: how an update would
    /// keep the lake now; [`LakePoint::None`] from an API without it.
    fn lake_point(&self) -> Result<updater::engine::LakePoint, String> {
        Ok(updater::engine::LakePoint::None)
    }
    /// `POST /updater/v1/lake/drbd/rollback`: an update's rollback point
    /// of the lake; [`LakePoint::None`] from an API without it.
    fn lake_rollback(
        &self,
        _id: &str,
        _action: updater::engine::LakeAction,
    ) -> Result<updater::engine::LakePoint, String> {
        Ok(updater::engine::LakePoint::None)
    }
    /// `GET /updater/v1/modules/{module}/role-backups/{id}`.
    fn role_backup(
        &self,
        _module: &str,
        _id: &str,
    ) -> Result<crate::role_backups::RoleBackupAnswer, String> {
        Err("this API does not back up a role's volume".into())
    }
}

/// The time: the system's, or a fake one in tests.
pub trait Clock {
    fn now(&self) -> DateTime<Utc>;
    fn wait(&self, d: Duration);
}

/// The system's clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
    fn wait(&self, d: Duration) {
        std::thread::sleep(d);
    }
}
