//! The PostgreSQL adapter (decision 0003): back up every database before an
//! update and check the backup, and restore it when going back failed, as
//! `tools/verify/postgres-backup.sh` verified on the PostgreSQL shipped.
//!
//! Every program runs inside the database's own container (`docker compose
//! exec -T`), so `pg_dump` is the server's version and the credentials are
//! the container's (`$POSTGRES_USER`); the agent holds none. A backup is a
//! directory `/var/lib/government-data/backups/<time>/` (`0700`):
//!
//! - `globals.sql`: roles, from `pg_dumpall --globals-only` (kept for a
//!   person; a restore into the same server needs none);
//! - `<database>.dump`: each database, `pg_dump --format=custom`;
//! - `databases`: their names, written last, once every dump read back
//!   whole (`pg_restore --list` and a full read: a dump cut short passes
//!   `--list` alone). Without it there is no backup.
//!
//! Before `databases` is written, the critical data the installed modules'
//! manifests name (their volumes and keys) is backed up beside the dumps
//! and checked ([`ModuleData`]); a restore puts it back after the
//! databases.

use std::path::{Path, PathBuf};

use crate::command::{Cmd, Runner};
use crate::compose;
use crate::module_data::ModuleData;
use updater::engine::Replica;

/// How many backups are kept.
pub const KEEP: usize = 10;

/// The databases of the server, but the maintenance one.
const DATABASES: &str = "select datname from pg_database \
    where not datistemplate and datname <> 'postgres' order by 1";

/// The PostgreSQL adapter.
pub struct Postgres {
    /// `/opt/government-data`.
    pub install: PathBuf,
    /// The module and the Compose service that run the database.
    pub module: String,
    pub service: String,
    /// `/var/lib/government-data/backups`.
    pub backups: PathBuf,
    /// `/etc/government-data`: its `configuration.yaml` is backed up.
    pub config: PathBuf,
    /// `/var/lib/government-data`: its `configuration/` is backed up.
    pub data_dir: PathBuf,
    pub runner: Box<dyn Runner>,
    /// How long the database's service may take to be healthy.
    pub wait_secs: u64,
    /// The modules' volumes and keys.
    pub data: ModuleData,
    /// Which volume holds which PostgreSQL major
    /// (`/var/lib/government-data/updater/postgres.json`, [`crate::pg_major`]).
    pub record: PathBuf,
    /// Where a major upgrade keeps its dump while it runs and its checks
    /// after (`/var/lib/government-data/postgres-upgrade`).
    pub work: PathBuf,
    /// For the verify test only: a step of a major upgrade made to fail.
    pub fail_at: Option<String>,
    /// A new server being restored (`qd restore --from-remote
    /// --databases`): the database's healthcheck needs the machine
    /// certificate install.sh makes only after, so it is waited for as
    /// accepting connections, not healthy.
    pub accepting_only: bool,
}

impl std::fmt::Debug for Postgres {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Postgres")
            .field("module", &self.module)
            .field("service", &self.service)
            .field("backups", &self.backups)
            .finish_non_exhaustive()
    }
}

/// A database name the agent passes on: letters, digits, `_` and `-`.
pub(crate) fn check_database(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 63
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(format!("the database {name:?} cannot name a backup file"))
    }
}

impl Postgres {
    /// government-data's `postgres` service, at `paths`; the modules' volumes
    /// emptied with `helper` before a restore.
    pub fn new(paths: &crate::paths::Paths, helper: &str) -> Self {
        Self {
            install: paths.install_dir().to_path_buf(),
            module: "core".into(),
            service: "postgres".into(),
            backups: paths.backups_dir(),
            config: paths.config_dir().to_path_buf(),
            data_dir: paths.data_dir().to_path_buf(),
            runner: Box::new(crate::command::System),
            wait_secs: 300,
            data: ModuleData::new(paths, helper),
            record: paths.data_dir().join("updater/postgres.json"),
            work: paths.data_dir().join("postgres-upgrade"),
            fail_at: None,
            accepting_only: false,
        }
    }

    /// The database's service started and waited for: healthy, or (for a
    /// new server's restore) accepting connections over TCP (the image's
    /// first-start server listens on its socket only).
    pub(crate) fn start(&self) -> Result<(), String> {
        let wait = self.wait_secs.to_string();
        if !self.accepting_only {
            let up = [
                "up",
                "--detach",
                "--no-build",
                "--wait",
                "--wait-timeout",
                &wait,
                &self.service,
            ];
            return self
                .run(&compose::command(&self.install, &self.module, &up)?)
                .map(|_| ());
        }
        let up = ["up", "--detach", "--no-build", &self.service];
        self.run(&compose::command(&self.install, &self.module, &up)?)?;
        let ready = self.in_database(r#"pg_isready -q -h 127.0.0.1 -U "$POSTGRES_USER""#, &[])?;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(self.wait_secs);
        loop {
            match self.run(&ready) {
                Ok(_) => return Ok(()),
                Err(e) if std::time::Instant::now() >= until => {
                    return Err(format!(
                        "the database did not accept connections in {wait} s: {e}"
                    ))
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_secs(2)),
            }
        }
    }

    /// `script` run by `sh` in the database's container as its superuser;
    /// `args` are `$1`... (never part of the script).
    pub(crate) fn in_database(&self, script: &str, args: &[&str]) -> Result<Cmd, String> {
        let mut all = vec!["exec", "-T", &self.service, "sh", "-c", script, "sh"];
        all.extend_from_slice(args);
        compose::command(&self.install, &self.module, &all)
    }

    fn run(&self, cmd: &Cmd) -> Result<String, String> {
        self.runner.run(cmd)
    }

    /// The databases to back up.
    fn databases(&self) -> Result<Vec<String>, String> {
        let script = format!(
            r#"psql -U "$POSTGRES_USER" -d postgres -v ON_ERROR_STOP=1 -Atc "{DATABASES}""#
        );
        let out = self.run(&self.in_database(&script, &[])?)?;
        let names: Vec<String> = out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        for n in &names {
            check_database(n)?;
        }
        if names.is_empty() {
            return Err("the server has no database to back up".into());
        }
        Ok(names)
    }

    /// The dump at `file` reads back whole and holds something.
    pub(crate) fn check_dump(&self, file: &Path) -> Result<(), String> {
        let list = self.run(&self.in_database("pg_restore --list", &[])?.stdin(file))?;
        let entries = list
            .lines()
            .filter(|l| !l.starts_with(';') && !l.trim().is_empty())
            .count();
        if entries == 0 {
            return Err(format!("{} holds nothing", file.display()));
        }
        self.run(
            &self
                .in_database("pg_restore --file=/dev/null", &[])?
                .stdin(file),
        )
        .map_err(|e| format!("{} does not read back whole: {e}", file.display()))?;
        Ok(())
    }

    /// Every backup but the newest [`KEEP`] removed (only directories this
    /// adapter names).
    fn prune(&self) -> Result<(), String> {
        let mut all: Vec<PathBuf> = std::fs::read_dir(&self.backups)
            .map_err(|e| format!("{}: {e}", self.backups.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_backup_name)
            })
            .collect();
        all.sort();
        for old in all.iter().take(all.len().saturating_sub(KEEP)) {
            std::fs::remove_dir_all(old).map_err(|e| format!("{}: {e}", old.display()))?;
        }
        Ok(())
    }
}

/// How backups are named: the time, to the millisecond, so they sort.
pub const NAME: &str = "%Y%m%dT%H%M%S%3fZ";

pub fn is_backup_name(name: &str) -> bool {
    chrono::NaiveDateTime::parse_from_str(name, NAME).is_ok()
}

impl Postgres {
    /// Every database dumped into `dir` and read back whole, the modules'
    /// critical data beside them, then the databases' names written: how
    /// many databases.
    fn dump_into(&self, dir: &Path, dump: &[Replica]) -> Result<usize, String> {
        let databases = self.databases()?;
        let globals = r#"pg_dumpall -U "$POSTGRES_USER" --globals-only"#;
        self.run(
            &self
                .in_database(globals, &[])?
                .stdout(&dir.join("globals.sql")),
        )?;
        for db in &databases {
            let t = std::time::Instant::now();
            let file = dir.join(format!("{db}.dump"));
            let dump = r#"pg_dump -U "$POSTGRES_USER" -d "$1" --format=custom"#;
            self.run(&self.in_database(dump, &[db])?.stdout(&file))?;
            self.check_dump(&file)?;
            tracing::info!(
                phase = "backing_up",
                database = %db,
                bytes = std::fs::metadata(&file).map_or(0, |m| m.len()),
                duration_ms = crate::log_tail::millis(t),
                "database dumped and read back"
            );
        }
        let pieces = self.data.back_up_into(dir, &databases, dump)?;
        tracing::info!(pieces, "module data backed up");
        let files = crate::installation_files::back_up(
            &crate::installation_files::Roots {
                install: &self.install,
                config: &self.config,
                data: &self.data_dir,
            },
            dir,
        )?;
        tracing::info!(files, "the installation's files backed up");
        let list = format!("{}\n", databases.join("\n"));
        std::fs::write(dir.join("databases"), list)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(databases.len())
    }
}

impl crate::host::Database for Postgres {
    /// Every database dumped and read back whole, with the modules' data
    /// and the volumes in `dump`, or no backup (and no update).
    fn back_up(&self, dump: &[Replica]) -> Result<PathBuf, String> {
        use std::os::unix::fs::DirBuilderExt;
        let name = chrono::Utc::now().format(NAME).to_string();
        let dir = self.backups.join(&name);
        std::fs::create_dir_all(&self.backups)
            .map_err(|e| format!("{}: {e}", self.backups.display()))?;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let dumped = self.dump_into(&dir, dump);
        if dumped.is_err() {
            // Not a backup: nothing of it is kept.
            let _ = std::fs::remove_dir_all(&dir);
        }
        let databases = dumped?;
        self.prune()?;
        tracing::info!(backup = %dir.display(), databases, "backup checked");
        Ok(dir)
    }

    fn major_plan(
        &self,
        previous: &updater::state::Modules,
        target: &updater::state::Modules,
    ) -> Result<Option<crate::pg_major::Plan>, String> {
        Postgres::major_plan(self, previous, target)
    }

    fn upgrade_major(&self, version: &str, plan: &crate::pg_major::Plan) -> Result<String, String> {
        Postgres::upgrade_major(self, version, plan)
    }

    fn follow_major(&self) -> Result<Option<String>, String> {
        Postgres::follow_major(self)
    }

    fn major_note(&self, version: &str) -> Option<String> {
        Postgres::major_note(self, version)
    }

    /// The machines' dumps of a role's volume, listed in the backup `id`.
    fn list_role_pieces(
        &self,
        id: &str,
        pieces: &[crate::role_backups::RolePiece],
    ) -> Result<(), String> {
        self.data.list_role_pieces(&self.backups.join(id), pieces)
    }

    /// The database's service brought up alone (the host stopped every
    /// module); every dump read back whole and naming its database before
    /// anything is dropped; then each database dropped and created again
    /// from its dump (owner, encoding, locale and grants as backed up), so
    /// nothing a newer version made in it survives; then the modules'
    /// data. A restore cut halfway is done again whole.
    fn restore(&self, backup: &Path) -> Result<(), String> {
        self.restore_databases(backup)?;
        self.data.restore(backup)
    }
}

impl Postgres {
    /// The databases of `backup` alone, as [`crate::host::Database::restore`]
    /// restores them (a new server's restore puts the modules' volumes
    /// back before any of their containers exists, decision 0034).
    pub fn restore_databases(&self, backup: &Path) -> Result<(), String> {
        let list = std::fs::read_to_string(backup.join("databases"))
            .map_err(|e| format!("{} is not a whole backup: {e}", backup.display()))?;
        let databases: Vec<&str> = list.lines().filter(|l| !l.is_empty()).collect();
        for db in &databases {
            check_database(db)?;
            let file = backup.join(format!("{db}.dump"));
            if !file.is_file() {
                return Err(format!("{} is missing", file.display()));
            }
        }
        self.start()?;
        // Nothing is dropped before every dump was read back.
        for db in &databases {
            self.check_restorable(&backup.join(format!("{db}.dump")), db)
                .map_err(|e| format!("nothing was dropped: {e}"))?;
        }
        for db in &databases {
            let t = std::time::Instant::now();
            let file = backup.join(format!("{db}.dump"));
            self.run(&self.in_database(DROP, &[db])?)
                .map_err(|e| format!("dropping {db} to restore it: {e}"))?;
            self.run(&self.in_database(RESTORE, &[])?.stdin(&file))
                .map_err(|e| format!("restoring {db}: {e}"))?;
            tracing::info!(
                phase = "restoring",
                database = %db,
                duration_ms = crate::log_tail::millis(t),
                "database restored from its dump"
            );
        }
        tracing::warn!(backup = %backup.display(), databases = databases.len(), "databases restored");
        Ok(())
    }
}

/// A database dropped, whoever is connected to it (no module runs while
/// restoring). `$1` is a name [`check_database`] passed.
const DROP: &str = r#"psql -U "$POSTGRES_USER" -d postgres -v ON_ERROR_STOP=1 -c "DROP DATABASE IF EXISTS \"$1\" WITH (FORCE)""#;

/// A dump restored as it was taken: `--create` makes its database from the
/// dump's own entry (owner, encoding, locale, its grants and settings),
/// then fills it; the first error stops it.
const RESTORE: &str = r#"pg_restore -U "$POSTGRES_USER" -d postgres --create --exit-on-error"#;

impl Postgres {
    /// The dump at `file` reads back whole, holds something and creates
    /// the database `db` (its `DATABASE` entry, listed with `--create`).
    pub(crate) fn check_restorable(&self, file: &Path, db: &str) -> Result<(), String> {
        let list = self.run(
            &self
                .in_database("pg_restore --list --create", &[])?
                .stdin(file),
        )?;
        let creates = list.lines().any(|l| {
            l.split_once(" DATABASE - ")
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .is_some_and(|name| name == db)
        });
        if !creates {
            return Err(format!(
                "{} does not create the database {db}",
                file.display()
            ));
        }
        self.check_dump(file)
    }
}

#[cfg(test)]
#[path = "postgres_tests.rs"]
mod tests;
