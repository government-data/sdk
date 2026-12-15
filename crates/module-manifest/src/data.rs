//! A module's data (decision 0002): what a backup covers.

use serde::Deserialize;

/// A module's data. A critical piece is backed up before every update; one
/// that is not (a cache) is kept on remove but not backed up.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Data {
    #[serde(default)]
    pub databases: Vec<Database>,
    #[serde(default)]
    pub volumes: Vec<Volume>,
    #[serde(default)]
    pub keys: Vec<Key>,
    /// The installation's PostgreSQL server, when this module runs it (the
    /// core): its major, so the agent upgrades the data when a release
    /// changes it (sdk decision 0030).
    #[serde(default)]
    pub postgres: Option<PostgresServer>,
}

/// The PostgreSQL server a module runs: the service, the major its image
/// runs, and the Compose volume holding its data directory. When a new
/// package declares a newer major than the data's, the agent dumps the
/// data from the old server and loads it into the new one on a volume of
/// its own, checks it and switches the variable
/// [`PostgresServer::VOLUME_VARIABLE`] of the module's `.env` to it; the
/// module's Compose file names the volume by that variable, defaulting to
/// `<module>_<volume>`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PostgresServer {
    /// The Compose service.
    pub service: String,
    /// The major its image runs (`PG_MAJOR` of the official images).
    pub major: u32,
    /// The Compose volume (its key in the Compose file).
    pub volume: String,
    /// Where the service mounts it, its data directory.
    #[serde(default = "data_path")]
    pub path: String,
    /// The image's name among the module's images; the service's when left
    /// out.
    #[serde(default)]
    pub image: Option<String>,
}

impl PostgresServer {
    /// The `.env` variable naming the volume in use.
    pub const VOLUME_VARIABLE: &'static str = "QD_POSTGRES_VOLUME";

    /// The image's name among the module's images.
    pub fn image_name(&self) -> &str {
        self.image.as_deref().unwrap_or(&self.service)
    }
}

fn data_path() -> String {
    "/var/lib/postgresql/data".into()
}

/// A database of the installation's PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Database {
    pub name: String,
    /// The agent creates it, with the module's role (decision 0009).
    #[serde(default)]
    pub create: bool,
    #[serde(default = "critical")]
    pub critical: bool,
}

/// A Compose volume, read through a service whose container mounts it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Volume {
    /// Names it in the backup.
    pub name: String,
    pub service: String,
    /// Where it is mounted in that service (absolute).
    pub path: String,
    #[serde(default = "critical")]
    pub critical: bool,
    /// How a critical volume is backed up before an update, as written:
    /// `None` when the key is left out ([`Volume::backup`] reads it).
    #[serde(default, rename = "backup")]
    written_backup: Option<Backup>,
}

impl Volume {
    /// How it is backed up: as written, [`Backup::Dump`] when left out.
    pub fn backup(&self) -> Backup {
        self.written_backup.unwrap_or_default()
    }

    /// Whether the manifest writes `backup`, `dump` or `replica`: a key an
    /// agent older than [`crate::REPLICA_BACKUP_AGENT`] refuses.
    pub fn backup_written(&self) -> bool {
        self.written_backup.is_some()
    }
}

/// How a critical volume is backed up (decision 0002).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backup {
    /// The agent copies it into the backup and checks the copy.
    #[default]
    Dump,
    /// A replica in sync is its backup: the agent does not copy it, and
    /// refuses the update unless the core says the replica is in sync.
    Replica,
}

/// A file under the module's directory (`/opt/government-data/<module>/`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Key {
    /// Relative to the module's directory.
    pub path: String,
    #[serde(default = "critical")]
    pub critical: bool,
}

fn critical() -> bool {
    true
}

impl Data {
    /// The critical pieces: what a backup must cover.
    pub fn critical(&self) -> Data {
        Data {
            databases: self
                .databases
                .iter()
                .filter(|d| d.critical)
                .cloned()
                .collect(),
            volumes: self
                .volumes
                .iter()
                .filter(|v| v.critical)
                .cloned()
                .collect(),
            keys: self.keys.iter().filter(|k| k.critical).cloned().collect(),
            postgres: self.postgres.clone(),
        }
    }

    /// The critical pieces the agent copies into a backup: every critical
    /// one but the volumes whose backup is a replica.
    pub fn dumped(&self) -> Data {
        let mut data = self.critical();
        data.volumes.retain(|v| v.backup() == Backup::Dump);
        data
    }

    /// The critical volumes whose backup is a replica in sync.
    pub fn replicated(&self) -> impl Iterator<Item = &Volume> {
        self.volumes
            .iter()
            .filter(|v| v.critical && v.backup() == Backup::Replica)
    }
}
