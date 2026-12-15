//! The major upgrade against real Docker (sdk decision 0030): a PostgreSQL
//! 16 with the installation's shape (the core's database with its
//! application, queue and metrics roles and pgcrypto; the modules' own
//! databases and roles, CONNECT revoked from PUBLIC; schemas, sequences,
//! views, a materialized view, functions, triggers, row security, enums,
//! domains, large objects, per-database and per-role settings) upgraded to
//! 17 through the agent's code path; going back to the old volume; a failed
//! load and a check that finds a difference, each leaving the old volume in
//! use and intact.
//!
//! Needs Docker and the images postgres:16-alpine and postgres:17-alpine;
//! run outside the sandbox:
//!
//! ```text
//! cargo test -p agent pg_major_docker -- --ignored --nocapture --test-threads=1
//! ```

use std::path::{Path, PathBuf};

use updater::state::{Module, Modules};

use crate::command::{Cmd, Runner, System};
use crate::paths::Paths;
use crate::pg_major::record::{Ended, Record};
use crate::postgres::Postgres;

const MODULE: &str = "qdpgtest";
const OLD: &str = "postgres:16-alpine";
const NEW: &str = "postgres:17-alpine";

const COMPOSE: &str = r#"name: qdpgtest
services:
  postgres:
    image: ${IMAGE_POSTGRES}
    environment:
      POSTGRES_USER: postgres
      POSTGRES_PASSWORD: ${QD_TEST_PG_PASSWORD}
      POSTGRES_DB: government_data
    volumes:
      - pgdata:/var/lib/postgresql/data
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U postgres -d government_data"]
      interval: 1s
      timeout: 3s
      retries: 60
  # Stands for the core's API: stopped with the rest, started again after
  # the switch (the update provisions with the core running).
  api:
    image: ${IMAGE_POSTGRES}
    entrypoint: ["sleep", "infinity"]
volumes:
  pgdata:
    name: ${QD_POSTGRES_VOLUME:-qdpgtest_pgdata}
"#;

/// The installation's shape, with throwaway passwords.
const SEED: &str = r#"
CREATE ROLE government_data_app LOGIN PASSWORD 'app-test-only';
CREATE ROLE qd_queue LOGIN;
CREATE ROLE qd_metrics LOGIN;
GRANT pg_monitor TO qd_metrics;
GRANT pg_read_all_stats, pg_signal_backend TO government_data_app;
ALTER ROLE government_data_app SET statement_timeout = '5min';
CREATE ROLE quality LOGIN PASSWORD 'quality-test-only';
CREATE ROLE orchestrator LOGIN PASSWORD 'orch-test-only';
CREATE ROLE bi_superset LOGIN PASSWORD 'bi-test-only';
CREATE DATABASE quality OWNER quality;
CREATE DATABASE orchestrator OWNER orchestrator;
CREATE DATABASE bi_superset OWNER bi_superset;
REVOKE CONNECT ON DATABASE government_data, quality, orchestrator, bi_superset FROM PUBLIC;
GRANT CONNECT ON DATABASE government_data TO government_data_app, qd_queue;
GRANT CREATE ON DATABASE government_data TO government_data_app;
GRANT CONNECT ON DATABASE quality TO quality;
GRANT CONNECT ON DATABASE orchestrator TO orchestrator;
GRANT CONNECT ON DATABASE bi_superset TO bi_superset;
ALTER DATABASE orchestrator SET work_mem = '8MB';
REVOKE CONNECT ON DATABASE postgres FROM PUBLIC;
GRANT CONNECT ON DATABASE postgres TO qd_metrics;
ALTER DATABASE postgres SET idle_session_timeout = '1h';
"#;

const CORE_DATA: &str = r#"
CREATE EXTENSION IF NOT EXISTS pgcrypto;
ALTER SCHEMA public OWNER TO government_data_app;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
SET ROLE government_data_app;
CREATE SCHEMA queue;
CREATE TYPE queue.state AS ENUM ('queued', 'running', 'done', 'failed');
CREATE DOMAIN queue.positive AS integer CHECK (VALUE > 0);
CREATE TABLE queue.jobs (
  id bigserial PRIMARY KEY, state queue.state NOT NULL, tries queue.positive DEFAULT 1,
  payload jsonb, secret bytea DEFAULT gen_random_bytes(16), at timestamptz DEFAULT now(),
  ratio double precision, amount numeric(18, 4), span interval, tags text[]
);
INSERT INTO queue.jobs (state, payload, ratio, amount, span, tags)
SELECT (ARRAY['queued','running','done','failed']::queue.state[])[1 + g % 4],
  jsonb_build_object('n', g, 'name', md5(g::text)), g / 7.0, g * 1.25, (g % 90) * interval '1 minute',
  ARRAY[md5(g::text), 'ñandú']
FROM generate_series(1, 200000) g;
CREATE INDEX jobs_state ON queue.jobs (state);
CREATE TABLE public.audit (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), what text, at timestamptz DEFAULT now());
INSERT INTO public.audit (what) SELECT 'event ' || g FROM generate_series(1, 5000) g;
ALTER TABLE public.audit ENABLE ROW LEVEL SECURITY;
CREATE POLICY audit_read ON public.audit FOR SELECT USING (true);
CREATE FUNCTION public.touch() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.at := now(); RETURN NEW; END $$;
CREATE TRIGGER audit_touch BEFORE UPDATE ON public.audit FOR EACH ROW EXECUTE FUNCTION public.touch();
CREATE VIEW queue.counts AS SELECT state, count(*) FROM queue.jobs GROUP BY state;
CREATE MATERIALIZED VIEW queue.done AS SELECT id FROM queue.jobs WHERE state = 'done';
CREATE TABLE queue.events (id int, at date NOT NULL) PARTITION BY RANGE (at);
CREATE TABLE queue.events_2026 PARTITION OF queue.events FOR VALUES FROM ('2026-01-01') TO ('2027-01-01');
INSERT INTO queue.events SELECT g, date '2026-01-01' + g % 300 FROM generate_series(1, 3000) g;
SELECT setval('queue.jobs_id_seq', 250000);
RESET ROLE;
GRANT USAGE ON SCHEMA queue TO qd_queue;
GRANT SELECT, UPDATE ON queue.jobs TO qd_queue;
ALTER DEFAULT PRIVILEGES FOR ROLE government_data_app IN SCHEMA queue GRANT SELECT ON TABLES TO qd_queue;
SELECT lo_from_bytea(0, 'a large object'::bytea);
"#;

const MODULE_DATA: &str = r#"
CREATE TABLE runs (id serial PRIMARY KEY, name text, at timestamptz DEFAULT now(), body text);
INSERT INTO runs (name, body) SELECT 'run ' || g, repeat('x', g % 500) FROM generate_series(1, 20000) g;
"#;

/// An installation under a temporary root, with its core-like module.
struct Lab {
    root: PathBuf,
    pg: Postgres,
}

fn run(cmd: Cmd) -> String {
    System
        .run(&cmd)
        .unwrap_or_else(|e| panic!("{}: {e}", cmd.short()))
}

fn docker(args: &[&str]) -> String {
    run(Cmd::new("docker", args.iter().copied()))
}

impl Lab {
    fn new(name: &str) -> Self {
        // The steps' lines and durations, with --nocapture.
        let _ = tracing_subscriber::fmt()
            .with_test_writer()
            .with_max_level(tracing::Level::INFO)
            .try_init();
        let root = std::env::temp_dir().join(format!("qd-pg-major-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::under(&root);
        let mut pg = Postgres::new(&paths, "busybox:1.37");
        pg.module = MODULE.into();
        pg.wait_secs = 120;
        let dir = pg.install.join(MODULE);
        std::fs::create_dir_all(dir.join("current")).unwrap();
        std::fs::write(dir.join("current/compose.yml"), COMPOSE).unwrap();
        let lab = Self { root, pg };
        lab.declare(16, OLD);
        let password = format!("test-only-{}", std::process::id());
        crate::pg_major::record::set_env(&lab.env(), "QD_TEST_PG_PASSWORD", Some(&password))
            .unwrap();
        lab.clean_docker();
        lab
    }

    fn env(&self) -> PathBuf {
        self.pg.install.join(MODULE).join(".env")
    }

    /// The module's package declaring `major` and its `.env` pinning
    /// `image`, as putting a version leaves them.
    fn declare(&self, major: u32, image: &str) {
        let manifest = format!(
            "name: {MODULE}\nversion: 1.4.0\ndata:\n  postgres:\n    service: postgres\n    major: {major}\n    volume: pgdata\n"
        );
        std::fs::write(
            self.pg.install.join(MODULE).join("current/module.yaml"),
            manifest,
        )
        .unwrap();
        crate::pg_major::record::set_env(&self.env(), "IMAGE_POSTGRES", Some(image)).unwrap();
    }

    /// After an upgrade: the module's other services run again (not
    /// recreated) for the update's provisioning, and the `postgres`
    /// database's grants came across.
    fn assert_others_up_and_grants_carried(&self) {
        assert_eq!(
            self.compose(&["ps", "--status", "running", "--services"])
                .lines()
                .filter(|l| l.trim() == "api")
                .count(),
            1,
            "the module's other services started again"
        );
        assert!(
            self.sql(
                "postgres",
                "SELECT has_database_privilege('qd_metrics', 'postgres', 'CONNECT') \
                 AND NOT has_database_privilege('quality', 'postgres', 'CONNECT')"
            ) == "t",
            "the postgres database's grants carried"
        );
    }

    fn compose(&self, args: &[&str]) -> String {
        run(crate::compose::command(&self.pg.install, MODULE, args).unwrap())
    }

    fn up(&self) {
        self.compose(&[
            "up",
            "--detach",
            "--wait",
            "--wait-timeout",
            "120",
            "postgres",
        ]);
    }

    /// `sql` in `db` through the Compose service, its rows.
    fn sql(&self, db: &str, sql: &str) -> String {
        let script = r#"psql -X -q -U "$POSTGRES_USER" -d "$1" -v ON_ERROR_STOP=1 -At -c "$2""#;
        run(self.pg.in_database(script, &[db, sql]).unwrap())
            .trim()
            .to_string()
    }

    /// A script run statement by statement in `db` (psql reading it).
    fn script(&self, db: &str, sql: &str) {
        let file = self.root.join("script.sql");
        std::fs::write(&file, sql).unwrap();
        let psql = r#"psql -X -q -U "$POSTGRES_USER" -d "$1" -v ON_ERROR_STOP=1 >/dev/null"#;
        run(self.pg.in_database(psql, &[db]).unwrap().stdin(&file));
    }

    fn seed(&self) {
        self.up();
        self.script("government_data", SEED);
        self.script("government_data", CORE_DATA);
        for db in ["quality", "orchestrator", "bi_superset"] {
            self.script(db, &format!("SET ROLE {db};\n{MODULE_DATA}"));
        }
    }

    fn modules(image: &str) -> Modules {
        Modules::from([(
            MODULE.to_string(),
            Module {
                version: "1.4.0".into(),
                images: [("postgres".to_string(), image.to_string())].into(),
            },
        )])
    }

    fn data_major(&self, volume: &str) -> String {
        let mount = format!("{volume}:/d:ro");
        docker(&[
            "run",
            "--rm",
            "-v",
            &mount,
            "--entrypoint",
            "cat",
            OLD,
            "/d/PG_VERSION",
        ])
        .trim()
        .to_string()
    }

    fn record(&self) -> Record {
        Record::load(&self.pg.record).unwrap()
    }

    fn fingerprint(&self) -> String {
        [
            (
                "government_data",
                "SELECT count(*) || ':' || sum(id) || ':' || sum(amount) FROM queue.jobs",
            ),
            ("government_data", "SELECT count(*) FROM public.audit"),
            (
                "government_data",
                "SELECT last_value FROM queue.jobs_id_seq",
            ),
            (
                "quality",
                "SELECT count(*) || ':' || sum(length(body)) FROM runs",
            ),
            ("orchestrator", "SELECT count(*) FROM runs"),
            ("bi_superset", "SELECT count(*) FROM runs"),
        ]
        .iter()
        .map(|(db, q)| self.sql(db, q))
        .collect::<Vec<_>>()
        .join(" ")
    }

    /// Upgrade to 17 as the engine and the host do it: put, plan, stop,
    /// upgrade.
    fn upgrade(&self) -> Result<String, String> {
        self.declare(17, NEW);
        let plan = self
            .pg
            .major_plan(&Self::modules(OLD), &Self::modules(NEW))?
            .expect("an upgrade is planned");
        self.compose(&["stop"]);
        self.pg.upgrade_major("1.5.0", &plan)
    }

    fn clean_docker(&self) {
        let _ = System.run(&crate::compose::command(&self.pg.install, MODULE, &["down"]).unwrap());
        let _ = System.run(&Cmd::new(
            "docker",
            [
                "rm",
                "-f",
                crate::pg_major::OLD_CONTAINER,
                crate::pg_major::NEW_CONTAINER,
            ],
        ));
        for v in ["qdpgtest_pgdata", "qdpgtest_pgdata_pg17"] {
            let _ = System.run(&Cmd::new("docker", ["volume", "rm", "-f", v]));
        }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.clean_docker();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn env_has(path: &Path, line: &str) -> bool {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .any(|l| l == line)
}

#[test]
#[ignore = "needs Docker: cargo test -p agent pg_major_docker -- --ignored --test-threads=1"]
fn pg_major_docker_upgrade_then_go_back_then_again() {
    let lab = Lab::new("upgrade");
    lab.seed();
    let before = lab.fingerprint();
    let t = std::time::Instant::now();
    let said = lab.upgrade().expect("upgraded");
    eprintln!("upgrade took {:?}: {said}", t.elapsed());
    assert!(
        said.starts_with("PostgreSQL 16 → 17 by dump and reload"),
        "{said}"
    );
    assert!(env_has(
        &lab.env(),
        "QD_POSTGRES_VOLUME=qdpgtest_pgdata_pg17"
    ));
    lab.assert_others_up_and_grants_carried();
    // The service runs 17 on the new volume, through Compose, with the same data.
    assert!(lab
        .sql("postgres", "SHOW server_version")
        .starts_with("17."));
    assert_eq!(lab.fingerprint(), before);
    assert_eq!(
        lab.sql(
            "government_data",
            "SELECT count(*) FROM pg_largeobject_metadata"
        ),
        "1"
    );
    assert_eq!(
        lab.sql(
            "government_data",
            "SELECT extversion FROM pg_extension WHERE extname = 'pgcrypto'"
        ),
        "1.3"
    );
    assert_eq!(
        lab.sql(
            "postgres",
            "SELECT has_database_privilege('quality', 'orchestrator', 'CONNECT')"
        ),
        "f"
    );
    assert_eq!(
        lab.sql(
            "postgres",
            "SELECT pg_has_role('government_data_app', 'pg_read_all_stats', 'MEMBER')"
        ),
        "t"
    );
    assert_eq!(
        lab.data_major("qdpgtest_pgdata"),
        "16",
        "the old volume untouched"
    );
    let record = lab.record();
    assert_eq!(
        record.active.as_ref().unwrap().volume,
        "qdpgtest_pgdata_pg17"
    );
    assert_eq!(record.kept[0].volume, "qdpgtest_pgdata");
    assert_eq!(record.last.as_ref().unwrap().ended, Ended::Switched);
    assert!(lab
        .pg
        .major_note("1.5.0")
        .unwrap()
        .contains("checked equal"));
    // No dump left behind.
    let leftovers: Vec<_> = walk(&lab.pg.work)
        .into_iter()
        .filter(|p| p.ends_with("dumpall.sql.gz"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    go_back(&lab, &before);

    // Again: the left volume is replaced by a fresh copy.
    lab.sql(
        "government_data",
        "INSERT INTO public.audit (what) VALUES ('on 16 again')",
    );
    let again = lab.fingerprint();
    lab.upgrade().expect("upgraded again");
    assert_eq!(lab.fingerprint(), again);
    assert_eq!(
        lab.sql(
            "government_data",
            "SELECT count(*) FROM public.audit WHERE what LIKE 'on %'"
        ),
        "1",
        "only what was written on the volume in use"
    );
    assert!(lab.record().stale.is_empty());
}

#[test]
#[ignore = "needs Docker: cargo test -p agent pg_major_docker -- --ignored --test-threads=1"]
fn pg_major_docker_a_failed_load_or_check_leaves_the_old_volume_in_use() {
    let mut lab = Lab::new("fails");
    lab.seed();
    let before = lab.fingerprint();
    for (step, says) in [
        ("restore", "loading the dump"),
        (
            "tamper",
            "checking the new server: 1 differences (database template1 differs)",
        ),
    ] {
        lab.pg.fail_at = Some(step.into());
        let err = lab.upgrade().expect_err("made to fail");
        eprintln!("{step}: {err}");
        assert!(err.contains(says), "{err}");
        assert!(
            err.ends_with("the data stays on volume qdpgtest_pgdata (PostgreSQL 16), untouched"),
            "{err}"
        );
        let volumes = docker(&[
            "volume",
            "ls",
            "-q",
            "--filter",
            "name=^qdpgtest_pgdata_pg17$",
        ]);
        assert!(volumes.trim().is_empty(), "the new volume removed");
        assert!(!std::fs::read_to_string(lab.env())
            .unwrap()
            .contains("QD_POSTGRES_VOLUME"));
        assert_eq!(lab.record().last.as_ref().unwrap().ended, Ended::Failed);
        assert_eq!(
            lab.pg.major_note("1.5.0").unwrap(),
            "PostgreSQL stayed on volume qdpgtest_pgdata (16), untouched"
        );
        // Going back puts 16 again: nothing to follow, it starts on its data.
        lab.declare(16, OLD);
        assert_eq!(lab.pg.follow_major().unwrap(), None);
        lab.up();
        assert!(lab
            .sql("postgres", "SHOW server_version")
            .starts_with("16."));
        assert_eq!(lab.fingerprint(), before);
    }
}

/// Written on 17, then the update goes back: the old volume, as it was.
fn go_back(lab: &Lab, before: &str) {
    lab.sql(
        "government_data",
        "INSERT INTO public.audit (what) VALUES ('on 17')",
    );
    lab.declare(16, OLD);
    let back = lab.pg.follow_major().unwrap().expect("went back");
    assert!(
        back.contains("went back to volume qdpgtest_pgdata (16)"),
        "{back}"
    );
    assert!(env_has(&lab.env(), "QD_POSTGRES_VOLUME=qdpgtest_pgdata"));
    lab.up();
    assert!(lab
        .sql("postgres", "SHOW server_version")
        .starts_with("16."));
    assert_eq!(lab.fingerprint(), before);
    let record = lab.record();
    assert_eq!(record.stale[0].volume, "qdpgtest_pgdata_pg17");
    assert_eq!(record.last.as_ref().unwrap().ended, Ended::WentBack);
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            all.extend(walk(&p));
        } else {
            all.push(p);
        }
    }
    all
}
