//! The servers an upgrade runs (sdk decision 0029): the old and the new
//! major each started alone, without a network, on its volume; the new
//! cluster made; each one's inventory read.

use super::inventory::{self, Inventory};
use super::{docker, Plan};
use crate::postgres::Postgres;

/// How often a starting server is asked whether it is ready.
const READY_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
/// The old server's settings files the new one takes (its access rules
/// and `ALTER SYSTEM`'s); `postgresql.conf` is the new image's.
const CARRY: &str = r#"for f in pg_hba.conf pg_ident.conf postgresql.auto.conf; do if [ -f "/qd-old/$f" ]; then cp "/qd-old/$f" "/qd-new/$f" && chown postgres:postgres "/qd-new/$f" && chmod 600 "/qd-new/$f" || exit 1; fi; done"#;

impl Postgres {
    /// `image` started as `name` on `volume`, alone (no network), as the
    /// image's `postgres` user; waited for until it answers.
    pub(super) fn start_server(
        &self,
        name: &str,
        volume: &str,
        image: &str,
        plan: &Plan,
    ) -> Result<(), String> {
        let path = plan.server.path.as_str();
        let mount = format!("{volume}:{path}");
        let pgdata = format!("PGDATA={path}");
        self.runner.run(&docker([
            "run",
            "--detach",
            "--name",
            name,
            "--network",
            "none",
            "--user",
            "postgres",
            "--shm-size",
            "256m",
            "--env",
            &pgdata,
            "--volume",
            &mount,
            "--entrypoint",
            "postgres",
            image,
            "-D",
            path,
            "-c",
            "listen_addresses=",
        ]))?;
        let tries = self.wait_secs.max(1);
        for _ in 0..tries {
            let ready = docker([
                "exec",
                name,
                "pg_isready",
                "-q",
                "-U",
                &plan.superuser,
                "-d",
                "postgres",
            ]);
            if self.runner.run(&ready).is_ok() {
                return Ok(());
            }
            let running = self
                .runner
                .run(&docker(["inspect", "--format", "{{.State.Running}}", name]))
                .unwrap_or_default();
            if running.trim() == "false" {
                break;
            }
            std::thread::sleep(READY_EVERY);
        }
        Err(format!(
            "{name} did not start: {}",
            self.container_logs(name)
        ))
    }

    pub(super) fn container_logs(&self, name: &str) -> String {
        let cmd = crate::command::Cmd::new(
            "sh",
            ["-c", r#"docker logs --tail 20 "$1" 2>&1"#, "sh", name],
        );
        let said = self.runner.run(&cmd).unwrap_or_else(|e| e);
        crate::log_tail::redact(&crate::log_tail::last_lines(&said, 800))
    }

    pub(super) fn stop_server(&self, name: &str) -> Result<(), String> {
        self.runner
            .run(&docker(["stop", "--time", "120", name]))
            .and_then(|_| self.runner.run(&docker(["rm", name])))
            .map(|_| ())
    }

    /// The new volume made (labelled as Compose's own, so Compose takes it
    /// as the project's), `initdb` run in it with the old cluster's locale,
    /// and the old settings files carried.
    pub(super) fn init_new(&self, plan: &Plan, before: &Inventory) -> Result<(), String> {
        let project = format!("com.docker.compose.project={}", self.module);
        let key = format!("com.docker.compose.volume={}", plan.server.volume);
        self.runner.run(&docker([
            "volume",
            "create",
            "--label",
            &project,
            "--label",
            &key,
            &plan.to.volume,
        ]))?;
        let path = plan.server.path.as_str();
        let mount = format!("{}:{path}", plan.to.volume);
        let user = format!("--username={}", plan.superuser);
        let mut args: Vec<String> = [
            "run",
            "--rm",
            "--network",
            "none",
            "--user",
            "postgres",
            "--volume",
            &mount,
            "--entrypoint",
            "initdb",
            &plan.to.image,
            "-D",
            path,
            &user,
            "--auth-local=trust",
            "--auth-host=scram-sha-256",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        args.extend(inventory::initdb_locale(&before.cluster.template1)?);
        self.runner.run(&docker(args))?;
        let old = format!("{}:/qd-old:ro", plan.from.volume);
        let new = format!("{}:/qd-new", plan.to.volume);
        self.runner.run(&docker([
            "run",
            "--rm",
            "--network",
            "none",
            "--user",
            "0",
            "--volume",
            &old,
            "--volume",
            &new,
            "--entrypoint",
            "sh",
            &plan.to.image,
            "-c",
            CARRY,
        ]))?;
        Ok(())
    }

    /// `container`'s inventory: the cluster's, then each database's.
    pub(super) fn inventory(&self, container: &str, plan: &Plan) -> Result<Inventory, String> {
        let query = |db: &str, sql: &str| -> Result<String, String> {
            let options = format!("PGOPTIONS={}", inventory::PGOPTIONS);
            self.runner.run(&docker([
                "exec",
                "--env",
                &options,
                container,
                "psql",
                "-X",
                "-A",
                "-t",
                "-q",
                "-U",
                &plan.superuser,
                "-d",
                db,
                "-v",
                "ON_ERROR_STOP=1",
                "-c",
                sql,
            ]))
        };
        let cluster: inventory::Cluster =
            serde_json::from_str(query("postgres", inventory::CLUSTER_SQL)?.trim())
                .map_err(|e| format!("the cluster's inventory: {e}"))?;
        let mut databases = std::collections::BTreeMap::new();
        for db in Inventory::database_names(&cluster) {
            crate::postgres::check_database(&db)?;
            let one: inventory::Database =
                serde_json::from_str(query(&db, inventory::DATABASE_SQL)?.trim())
                    .map_err(|e| format!("{db}'s inventory: {e}"))?;
            databases.insert(db, one);
        }
        Ok(Inventory { cluster, databases })
    }
}
