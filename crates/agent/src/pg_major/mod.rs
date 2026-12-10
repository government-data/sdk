//! A PostgreSQL major upgrade through the agent (sdk decision 0030).
//!
//! The core's manifest declares the major its PostgreSQL image runs
//! (`data.postgres.major`). When an update's new package declares a newer
//! one than the data's (`PG_VERSION` of the volume in use), the engine asks
//! the agent, after the new packages and images are put and before anything
//! is provisioned or started, to:
//!
//! 1. check the disk (the new cluster and the dump: about twice the data);
//! 2. stop every module (no writer);
//! 3. start the old major alone on its volume, without a network, and take
//!    its inventory ([`inventory`]);
//! 4. `pg_dumpall` it (roles and every database), compressed, then stop it:
//!    from here its volume is never written again;
//! 5. make a new volume (`<module>_<volume>_pg<major>`), `initdb` the new
//!    major in it with template1's locale, the old `pg_hba.conf`,
//!    `pg_ident.conf` and `postgresql.auto.conf`, start it alone, load the
//!    dump (first error stops it), `ANALYZE` it;
//! 6. take the new inventory and compare: rows and row checksums of every
//!    table, sequences, objects, grants, roles, databases;
//! 7. switch: the record ([`record`]) and the module's `.env`
//!    (`QD_POSTGRES_VOLUME`) name the new volume, the old one is kept
//!    untouched, then the service comes up on it through Compose.
//!
//! A failure before the switch removes the new volume and leaves the data
//! where it was. Going back after the switch is pointing at the old volume
//! again: whenever a version is put whose package declares an older major
//! with a kept volume ([`Postgres::follow_major`]), no restore needed. The
//! old volume goes only by `qd postgres drop-old`.

use std::path::Path;

use module_manifest::PostgresServer;
use updater::state::Modules;

use crate::command::Cmd;
use crate::postgres::Postgres;

pub mod cli;
pub mod inventory;
pub mod record;
mod servers;
mod steps;

use record::{Ended, Record, Vol};

/// The containers an upgrade runs the old and the new server in.
pub const OLD_CONTAINER: &str = "qd-pg-upgrade-old";
pub const NEW_CONTAINER: &str = "qd-pg-upgrade-new";

/// What an upgrade moves: from the data's volume and major to a new volume
/// of the declared major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub server: PostgresServer,
    /// The bootstrap superuser (`POSTGRES_SUPERUSER`, `postgres`).
    pub superuser: String,
    pub from: Vol,
    pub to: Vol,
    /// The old data's size, in KiB.
    pub size_kib: u64,
}

/// `docker` with `args`.
pub(crate) fn docker<I, S>(args: I) -> Cmd
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    Cmd::new("docker", args)
}

impl Postgres {
    /// The server the installed core's package declares, if any.
    pub(crate) fn server(&self) -> Result<Option<PostgresServer>, String> {
        Ok(crate::manifests::read(&self.install, &self.module)?.and_then(|m| m.data.postgres))
    }

    /// The module's `.env`.
    fn env_file(&self) -> std::path::PathBuf {
        self.install.join(&self.module).join(".env")
    }

    /// Compose's own name for the server's volume.
    fn default_volume(&self, server: &PostgresServer) -> String {
        format!("{}_{}", self.module, server.volume)
    }

    /// Whether Docker has the volume `name`.
    fn volume_exists(&self, name: &str) -> Result<bool, String> {
        let filter = format!("name=^{name}$");
        let out = self
            .runner
            .run(&docker(["volume", "ls", "--quiet", "--filter", &filter]))?;
        Ok(out.lines().any(|l| l.trim() == name))
    }

    /// The major the official image `image` runs (`PG_MAJOR`), if it says.
    fn image_major(&self, image: &str) -> Result<Option<u32>, String> {
        let out = self.runner.run(&docker([
            "image",
            "inspect",
            "--format",
            "{{json .Config.Env}}",
            image,
        ]))?;
        let env: Vec<String> = serde_json::from_str(out.trim()).unwrap_or_default();
        Ok(env
            .iter()
            .find_map(|e| e.strip_prefix("PG_MAJOR="))
            .and_then(|v| v.trim().parse().ok()))
    }

    /// The major of the data directory in `volume` (its `PG_VERSION`),
    /// read with `image` without starting anything.
    fn data_major(&self, volume: &str, image: &str) -> Result<u32, String> {
        let mount = format!("{volume}:/qd-data:ro");
        let out = self.runner.run(&docker([
            "run",
            "--rm",
            "--network",
            "none",
            "--volume",
            &mount,
            "--entrypoint",
            "cat",
            image,
            "/qd-data/PG_VERSION",
        ]))?;
        out.trim()
            .parse()
            .map_err(|_| format!("{volume}: PG_VERSION says {:?}", out.trim()))
    }

    /// The upgrade the core's put package asks for, against the data in
    /// use: `None` when its major is the data's (or it declares none, or
    /// there is no data yet). Refused, before anything is stopped: a
    /// declared major the image contradicts, an older major than the
    /// data's, too little disk.
    pub fn major_plan(&self, previous: &Modules, target: &Modules) -> Result<Option<Plan>, String> {
        let Some(server) = self.server()? else {
            return Ok(None);
        };
        let Some(to_image) = target
            .get(&self.module)
            .and_then(|m| m.images.get(server.image_name()))
            .cloned()
        else {
            return Ok(None);
        };
        let record = Record::load(&self.record)?;
        let from_volume = record
            .active
            .as_ref()
            .map_or_else(|| self.default_volume(&server), |v| v.volume.clone());
        if !self.volume_exists(&from_volume)? {
            tracing::info!(volume = %from_volume, "no PostgreSQL data yet: nothing to upgrade");
            return Ok(None);
        }
        if let Some(image_major) = self.image_major(&to_image)? {
            if image_major != server.major {
                return Err(format!(
                    "the core's package declares PostgreSQL {} but its image runs {image_major}",
                    server.major
                ));
            }
        }
        let data_major = self.data_major(&from_volume, &to_image)?;
        if data_major == server.major {
            return Ok(None);
        }
        self.check_names_volume()?;
        if data_major > server.major {
            return Err(format!(
                "the data in {from_volume} is PostgreSQL {data_major}; going down to {} is not supported",
                server.major
            ));
        }
        let from_image = record
            .active
            .as_ref()
            .filter(|v| v.volume == from_volume)
            .map(|v| v.image.clone())
            .or_else(|| {
                previous
                    .get(&self.module)
                    .and_then(|m| m.images.get(server.image_name()))
                    .cloned()
            })
            .ok_or_else(|| {
                format!("which image ran PostgreSQL {data_major} on {from_volume} is not known")
            })?;
        let now = chrono::Utc::now();
        let to_volume = format!("{}_pg{}", self.default_volume(&server), server.major);
        let mut plan = Plan {
            superuser: record::env_value(&self.env_file(), "POSTGRES_SUPERUSER")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "postgres".into()),
            from: Vol {
                volume: from_volume,
                major: data_major,
                image: from_image,
                since: now,
            },
            to: Vol {
                volume: to_volume,
                major: server.major,
                image: to_image,
                since: now,
            },
            server,
            size_kib: 0,
        };
        plan.size_kib = self.check_disk(&plan)?;
        Ok(Some(plan))
    }

    /// After a version was put: when its core package declares a major
    /// whose data is on a kept volume (the update went back after an
    /// upgrade switched), that volume is in use again and the newer one
    /// left; the `.env` always names the volume in use. What it did.
    pub fn follow_major(&self) -> Result<Option<String>, String> {
        let Some(server) = self.server()? else {
            return Ok(None);
        };
        if !Record::exists(&self.record) {
            return Ok(None);
        }
        let mut record = Record::load(&self.record)?;
        let Some(active) = record.active.clone() else {
            return Ok(None);
        };
        let variable = PostgresServer::VOLUME_VARIABLE;
        if active.major <= server.major {
            // In use, or an upgrade to come (it switches by itself).
            if record::env_value(&self.env_file(), variable).as_deref()
                != Some(active.volume.as_str())
            {
                record::set_env(&self.env_file(), variable, Some(&active.volume))?;
            }
            return Ok(None);
        }
        let Some(i) = record.kept.iter().position(|v| v.major == server.major) else {
            return Err(format!(
                "the core's package declares PostgreSQL {} and no volume of it is kept (the data is {} on {})",
                server.major, active.major, active.volume
            ));
        };
        let now = chrono::Utc::now();
        let mut back = record.kept.remove(i);
        back.since = now;
        let mut left = active;
        left.since = now;
        record::set_env(&self.env_file(), variable, Some(&back.volume))?;
        let said = format!(
            "PostgreSQL went back to volume {} ({}) as it was before the upgrade; what was written \
             on {} since the switch stays only in {} (`qd postgres drop-old` removes it)",
            back.volume, back.major, left.major, left.volume
        );
        if let Some(last) = record.last.as_mut() {
            last.ended = Ended::WentBack;
            last.detail = said.clone();
            last.at = now;
        }
        record.stale.retain(|v| v.volume != left.volume);
        record.stale.push(left);
        record.active = Some(back);
        record.save(&self.record)?;
        tracing::warn!(phase = "upgrading_database", "{said}");
        Ok(Some(said))
    }

    /// What the upgrade during the update to `version` did, or going back
    /// from it, for the update's outcome.
    pub fn major_note(&self, version: &str) -> Option<String> {
        let record = Record::load(&self.record).ok()?;
        let last = record.last.filter(|l| l.version == version)?;
        Some(match last.ended {
            Ended::Switched | Ended::WentBack => last.detail,
            Ended::Failed => format!(
                "PostgreSQL stayed on volume {} ({}), untouched",
                last.from.volume, last.from.major
            ),
        })
    }

    /// The put package's Compose files name the server's volume by
    /// [`PostgresServer::VOLUME_VARIABLE`]: without it the switch could
    /// not move the service to the new volume.
    fn check_names_volume(&self) -> Result<(), String> {
        let current = self.install.join(&self.module).join("current");
        let named = walk_yaml(&current).iter().any(|f| {
            std::fs::read_to_string(f).is_ok_and(|t| t.contains(PostgresServer::VOLUME_VARIABLE))
        });
        if named {
            Ok(())
        } else {
            Err(format!(
                "the {} package's Compose files do not name PostgreSQL's volume by {}: it cannot switch to a new one",
                self.module,
                PostgresServer::VOLUME_VARIABLE
            ))
        }
    }

    /// The record's file, for `qd postgres`.
    pub fn record_path(&self) -> &Path {
        &self.record
    }
}

/// Every `.yml` and `.yaml` file under `dir`.
fn walk_yaml(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            all.extend(walk_yaml(&path));
        } else if path.extension().is_some_and(|e| e == "yml" || e == "yaml") {
            all.push(path);
        }
    }
    all
}

#[cfg(test)]
#[path = "../pg_major_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "../pg_major_docker_tests.rs"]
mod docker_tests;
