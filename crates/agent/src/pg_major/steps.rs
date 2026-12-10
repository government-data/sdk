//! The upgrade's steps (see the module's documentation), each logged with
//! its duration under `phase = "upgrading_database"`.

use std::path::Path;
use std::time::Instant;

use super::inventory::{self, Inventory};
use super::record::{self, Ended, Last, Record};
use super::{docker, Plan, NEW_CONTAINER, OLD_CONTAINER};
use crate::compose;
use crate::postgres::Postgres;

/// How many attempts' folders are kept.
const KEEP_ATTEMPTS: usize = 5;
/// Room left on top of what the upgrade writes, in KiB.
const MARGIN_KIB: u64 = 512 * 1024;

/// `df -Pk`'s last line: the filesystem and its free KiB.
fn df_line(out: &str) -> Result<(String, u64), String> {
    let line = out.lines().last().unwrap_or_default();
    let fields: Vec<&str> = line.split_whitespace().collect();
    match (fields.first(), fields.get(3).and_then(|f| f.parse().ok())) {
        (Some(fs), Some(free)) => Ok(((*fs).to_string(), free)),
        _ => Err(format!("df said {line:?}")),
    }
}

/// KiB as a person reads them.
fn size(kib: u64) -> String {
    let mib = kib as f64 / 1024.0;
    if mib >= 1024.0 {
        format!("{:.1} GB", mib / 1024.0)
    } else {
        format!("{mib:.0} MB")
    }
}

/// A duration as a person reads it.
fn took(t: Instant) -> String {
    let s = t.elapsed().as_secs();
    if s >= 60 {
        format!("{} min {} s", s / 60, s % 60)
    } else {
        format!("{s} s")
    }
}

/// The superuser's own `CREATE ROLE` line in `pg_dumpall`'s output: the new
/// cluster has it already (its bootstrap superuser), so the load skips it.
pub(super) fn create_superuser_line(superuser: &str) -> String {
    let plain = superuser
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && superuser
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain {
        format!("CREATE ROLE {superuser};")
    } else {
        format!("CREATE ROLE \"{}\";", superuser.replace('"', "\"\""))
    }
}

/// The dump, compressed, as the old server's own `pg_dumpall` writes it,
/// then the properties of the two databases it does not create
/// (`postgres` and `template1`: their contents only, since the new cluster
/// has them): their grants, settings and comment, as `pg_dump --create`
/// writes them. The core revokes CONNECT on `postgres` from PUBLIC and
/// grants it to its metrics role; without these lines the new server had
/// PUBLIC back and the metrics role out, and the check refused the upgrade
/// (VM update test of 2026-12-09).
const DUMP: &str = r#"set -o pipefail; { pg_dumpall -U "$1"; for d in postgres template1; do printf '\\connect %s\n' "$d"; pg_dump -U "$1" -d "$d" --create --schema-only | { grep -E '^(GRANT|REVOKE) .* ON DATABASE |^ALTER DATABASE .* SET |^COMMENT ON DATABASE ' || true; }; done; } | gzip -1"#;
/// The dump loaded into the new server, its superuser's `CREATE ROLE`
/// (`$2`) skipped once among the roles (before the first `\connect`); the
/// first error stops it.
const LOAD: &str = r#"set -o pipefail; gunzip -c | awk -v l="$2" '/^\\connect /{g=1} !g && !s && $0==l {s=1; next} {print}' | psql -X -q -U "$1" -d postgres -v ON_ERROR_STOP=1"#;

impl Postgres {
    /// The old data's size, checked against the free space of Docker's
    /// volumes and of the dump's folder (both on one filesystem: their
    /// sum); its size in KiB.
    pub(super) fn check_disk(&self, plan: &Plan) -> Result<u64, String> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.work)
            .map_err(|e| format!("{}: {e}", self.work.display()))?;
        let mount = format!("{}:/qd-data:ro", plan.from.volume);
        let out = self.runner.run(&docker([
            "run",
            "--rm",
            "--network",
            "none",
            "--volume",
            &mount,
            "--entrypoint",
            "sh",
            &plan.to.image,
            "-c",
            "du -sk /qd-data | cut -f1; df -Pk /qd-data | tail -n 1",
        ]))?;
        let used: u64 = out
            .lines()
            .next()
            .and_then(|l| l.trim().parse().ok())
            .ok_or_else(|| format!("du said {:?}", out.lines().next().unwrap_or_default()))?;
        let (volumes_fs, volumes_free) = df_line(&out)?;
        let work = self.work.display().to_string();
        let (work_fs, work_free) = df_line(
            &self
                .runner
                .run(&crate::command::Cmd::new("df", ["-Pk", &work]))?,
        )?;
        // The new cluster is about the old one's size (less its bloat), the
        // dump at most about it.
        let cluster = used + used / 10 + MARGIN_KIB;
        let dump = used + MARGIN_KIB;
        let short = if volumes_fs == work_fs {
            (volumes_free < cluster + dump)
                .then(|| (volumes_fs.clone(), cluster + dump, volumes_free))
        } else if volumes_free < cluster {
            Some((volumes_fs.clone(), cluster, volumes_free))
        } else {
            (work_free < dump).then(|| (work_fs.clone(), dump, work_free))
        };
        tracing::info!(
            phase = "upgrading_database",
            step = "disk",
            data_kib = used,
            volumes_free_kib = volumes_free,
            dump_free_kib = work_free,
            same_filesystem = volumes_fs == work_fs,
            "disk checked for the PostgreSQL upgrade"
        );
        if let Some((fs, need, free)) = short {
            return Err(format!(
                "not enough disk to upgrade PostgreSQL {} to {}: {} needs {} free (the data is {}; \
                 the new copy and the dump), it has {}",
                plan.from.major,
                plan.to.major,
                fs,
                size(need),
                size(used),
                size(free)
            ));
        }
        Ok(used)
    }

    /// The upgrade `plan` for the update to `version`, every module stopped
    /// (by the host): what it did, or why not with the data where it was.
    pub fn upgrade_major(&self, version: &str, plan: &Plan) -> Result<String, String> {
        let t = Instant::now();
        let mut record = Record::load(&self.record)?;
        self.clear_leftovers(&record, plan)?;
        record.stale.retain(|v| v.volume != plan.to.volume);
        record.building = Some(plan.to.volume.clone());
        record.save(&self.record)?;
        self.prune_attempts();
        let dir = self
            .work
            .join(chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string());
        let moved = self.dump_and_load(plan, &dir);
        let _ = std::fs::remove_file(dir.join("dumpall.sql.gz"));
        self.remove_containers();
        let mut record = Record::load(&self.record)?;
        record.building = None;
        let checked = match moved {
            Ok(checked) => checked,
            Err(e) => {
                let _ = self
                    .runner
                    .run(&docker(["volume", "rm", "--force", &plan.to.volume]));
                let why = format!(
                    "PostgreSQL {} → {}: {e}; the data stays on volume {} (PostgreSQL {}), untouched",
                    plan.from.major, plan.to.major, plan.from.volume, plan.from.major
                );
                record.last = Some(last(version, plan, Ended::Failed, &why));
                record.save(&self.record)?;
                return Err(why);
            }
        };
        let (tables, rows, sequences) = checked.0.totals();
        let mut said = format!(
            "PostgreSQL {} → {} by dump and reload in {}: {} databases, {tables} tables, {rows} rows \
             and {sequences} sequences checked equal; the old data kept untouched in volume {} \
             (`qd postgres drop-old` removes it)",
            plan.from.major,
            plan.to.major,
            took(t),
            checked.0.databases.len(),
            plan.from.volume
        );
        if !checked.1.is_empty() {
            said.push_str(&format!("; {}", checked.1.join(", ")));
        }
        self.switch(&mut record, version, plan, &said)?;
        self.up_on_new(plan)?;
        self.others_up()?;
        tracing::info!(
            phase = "upgrading_database",
            step = "done",
            duration_ms = crate::log_tail::millis(t),
            "{said}"
        );
        Ok(said)
    }

    /// A step's line, with its duration.
    fn logged<T>(step: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let t = Instant::now();
        let done = f().map_err(|e| format!("{step}: {e}"))?;
        tracing::info!(
            phase = "upgrading_database",
            step,
            duration_ms = crate::log_tail::millis(t),
            "PostgreSQL upgrade step done"
        );
        Ok(done)
    }

    /// The servers' containers of an attempt cut short, and the volume it
    /// was building (never the one in use, never a kept one).
    fn clear_leftovers(&self, record: &Record, plan: &Plan) -> Result<(), String> {
        self.remove_containers();
        let in_use: Vec<&str> = record
            .active
            .iter()
            .chain(record.kept.iter())
            .map(|v| v.volume.as_str())
            .chain([plan.from.volume.as_str()])
            .collect();
        if in_use.contains(&plan.to.volume.as_str()) {
            return Err(format!(
                "{} is in use or kept: not overwritten",
                plan.to.volume
            ));
        }
        for v in record.building.iter().chain([&plan.to.volume]) {
            if !in_use.contains(&v.as_str()) && self.volume_exists(v)? {
                tracing::warn!(volume = %v, "a PostgreSQL upgrade's volume from an earlier attempt is removed: this one makes it again");
                self.runner.run(&docker(["volume", "rm", "--force", v]))?;
            }
        }
        Ok(())
    }

    /// The attempts' folders (their checks and the load's output) but the
    /// newest [`KEEP_ATTEMPTS`] removed.
    fn prune_attempts(&self) {
        let mut all: Vec<_> = std::fs::read_dir(&self.work)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        all.sort();
        for old in all.iter().take(all.len().saturating_sub(KEEP_ATTEMPTS)) {
            let _ = std::fs::remove_dir_all(old);
        }
    }

    fn remove_containers(&self) {
        let _ = self.runner.run(&docker([
            "rm",
            "--force",
            "--volumes",
            OLD_CONTAINER,
            NEW_CONTAINER,
        ]));
    }

    /// Steps 3 to 6: the old server's inventory and dump, the new cluster
    /// loaded from it, its inventory compared. The inventory, and what is
    /// only told.
    fn dump_and_load(&self, plan: &Plan, dir: &Path) -> Result<(Inventory, Vec<String>), String> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let dump = dir.join("dumpall.sql.gz");
        Self::logged("starting the old server", || {
            self.start_server(OLD_CONTAINER, &plan.from.volume, &plan.from.image, plan)
        })?;
        let before = Self::logged("counting the old server", || {
            self.inventory(OLD_CONTAINER, plan)
        })?;
        self.keep_json(&dir.join("before.json"), &before);
        self.fail_here("dump", plan, &before)?;
        Self::logged("dumping the old server", || {
            let user = plan.superuser.as_str();
            let cmd = docker(["exec", OLD_CONTAINER, "sh", "-c", DUMP, "sh", user]).stdout(&dump);
            self.runner.run(&cmd).map(|_| ())
        })?;
        tracing::info!(
            phase = "upgrading_database",
            bytes = std::fs::metadata(&dump).map_or(0, |m| m.len()),
            "PostgreSQL {} dumped",
            plan.from.major
        );
        Self::logged("stopping the old server", || {
            self.stop_server(OLD_CONTAINER)
        })?;
        Self::logged("making the new cluster", || self.init_new(plan, &before))?;
        Self::logged("starting the new server", || {
            self.start_server(NEW_CONTAINER, &plan.to.volume, &plan.to.image, plan)
        })?;
        self.fail_here("restore", plan, &before)?;
        Self::logged("loading the dump", || {
            let line = create_superuser_line(&plan.superuser);
            let user = plan.superuser.as_str();
            let cmd = docker([
                "exec",
                "-i",
                NEW_CONTAINER,
                "sh",
                "-c",
                LOAD,
                "sh",
                user,
                &line,
            ])
            .stdin(&dump)
            .stdout(&dir.join("load.log"));
            self.runner.run(&cmd).map(|_| ())
        })?;
        Self::logged("analyzing the new server", || {
            let user = plan.superuser.as_str();
            let cmd = docker([
                "exec",
                NEW_CONTAINER,
                "vacuumdb",
                "-U",
                user,
                "--all",
                "--analyze-only",
                "--quiet",
            ]);
            self.runner.run(&cmd).map(|_| ())
        })?;
        self.fail_here("tamper", plan, &before)?;
        let after = Self::logged("counting the new server", || {
            self.inventory(NEW_CONTAINER, plan)
        })?;
        self.keep_json(&dir.join("after.json"), &after);
        let (differs, told) = inventory::compare(&before, &after);
        if !differs.is_empty() {
            let shown: Vec<&String> = differs.iter().take(10).collect();
            return Err(format!(
                "checking the new server: {} differences ({}{})",
                differs.len(),
                shown
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
                if differs.len() > 10 { "; …" } else { "" }
            ));
        }
        Self::logged("stopping the new server", || {
            self.stop_server(NEW_CONTAINER)
        })?;
        Ok((before, told))
    }

    /// For the verify test (`fail_at`): a step made to fail as a real
    /// failure would. `dump`: refused; `restore`: the new server already
    /// holds a database the dump creates, so the load stops on it;
    /// `tamper`: the new server changed after the load, so the check
    /// finds it.
    fn fail_here(&self, step: &str, plan: &Plan, before: &Inventory) -> Result<(), String> {
        if self.fail_at.as_deref() != Some(step) {
            return Ok(());
        }
        let sql = match step {
            "tamper" => {
                "UPDATE pg_database SET datconnlimit = 7 WHERE datname = 'template1'".to_string()
            }
            "restore" => {
                let taken = before
                    .databases
                    .keys()
                    .find(|d| !matches!(d.as_str(), "postgres" | "template1"))
                    .ok_or("no database to take")?;
                format!("CREATE DATABASE \"{taken}\"")
            }
            _ => return Err(format!("{step} made to fail")),
        };
        self.runner
            .run(&docker([
                "exec",
                NEW_CONTAINER,
                "psql",
                "-X",
                "-q",
                "-U",
                &plan.superuser,
                "-d",
                "postgres",
                "-c",
                &sql,
            ]))
            .map(|_| ())
    }

    /// A summary kept beside the attempt (names and counts only).
    fn keep_json(&self, path: &Path, inventory: &Inventory) {
        if let Ok(json) = serde_json::to_vec_pretty(inventory) {
            let _ = record::write_whole(path, &json);
        }
    }

    /// Step 7: the record and the `.env` name the new volume, the old one
    /// kept.
    fn switch(
        &self,
        record: &mut Record,
        version: &str,
        plan: &Plan,
        said: &str,
    ) -> Result<(), String> {
        let now = chrono::Utc::now();
        let mut from = plan.from.clone();
        from.since = now;
        let mut to = plan.to.clone();
        to.since = now;
        record.kept.retain(|v| v.volume != from.volume);
        record.kept.push(from);
        record.active = Some(to);
        record.last = Some(last(version, plan, Ended::Switched, said));
        record.save(&self.record)?;
        let variable = module_manifest::PostgresServer::VOLUME_VARIABLE;
        record::set_env(
            &self.install.join(&self.module).join(".env"),
            variable,
            Some(&plan.to.volume),
        )?;
        tracing::info!(
            phase = "upgrading_database",
            step = "switch",
            from = %plan.from.volume,
            to = %plan.to.volume,
            "PostgreSQL's volume switched"
        );
        Ok(())
    }

    /// The module's other services (the core's API, Traefik, its web)
    /// started again as they were before the upgrade, not recreated: the
    /// update provisions the new packages next, which talks to the running
    /// core as it does without a major upgrade, and only then starts the
    /// new version. With them left stopped, provisioning lake-rustfs found
    /// the core's API down and the update went back (VM update test
    /// 1.4.2 → 1.4.4).
    fn others_up(&self) -> Result<(), String> {
        Self::logged("starting the module's other services again", || {
            let wait = self.wait_secs.to_string();
            let up = [
                "up",
                "--detach",
                "--no-build",
                "--no-recreate",
                "--wait",
                "--wait-timeout",
                &wait,
            ];
            self.runner
                .run(&compose::command(&self.install, &self.module, &up)?)
                .map(|_| ())
        })
    }

    /// The service brought up through Compose on the new volume, and the
    /// major it answers checked.
    fn up_on_new(&self, plan: &Plan) -> Result<(), String> {
        Self::logged("starting the service on the new volume", || {
            let wait = self.wait_secs.to_string();
            let up = [
                "up",
                "--detach",
                "--no-build",
                "--wait",
                "--wait-timeout",
                &wait,
                &plan.server.service,
            ];
            self.runner
                .run(&compose::command(&self.install, &self.module, &up)?)?;
            let script = r#"psql -U "$POSTGRES_USER" -d postgres -XAtc "show server_version_num""#;
            let num = self.runner.run(&self.in_database(script, &[])?)?;
            let major = num.trim().parse::<u32>().map(|n| n / 10000).unwrap_or(0);
            if major != plan.to.major {
                return Err(format!(
                    "the service answers PostgreSQL {major}, not {}",
                    plan.to.major
                ));
            }
            Ok(())
        })
    }
}

fn last(version: &str, plan: &Plan, ended: Ended, detail: &str) -> Last {
    Last {
        version: version.into(),
        from: plan.from.clone(),
        to: plan.to.clone(),
        ended,
        detail: detail.into(),
        at: chrono::Utc::now(),
    }
}
