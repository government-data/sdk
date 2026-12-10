//! The major upgrade's decisions with a fake `docker` (the real one runs in
//! `pg_major_docker_tests.rs`).

use std::path::PathBuf;

use updater::state::{Module, Modules};

use super::inventory::{self, Inventory};
use super::record::{self, Ended, Last, Record, Vol};
use crate::command::fake::Fake;
use crate::paths::Paths;
use crate::postgres::Postgres;

const OLD: &str = "r/postgres@sha256:16";
const NEW: &str = "r/postgres@sha256:17";

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("agent-pg-major-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    root
}

fn with(root: &std::path::Path, major: Option<u32>, fake: Fake) -> Postgres {
    let mut p = Postgres::new(&Paths::under(root), "r/busybox@sha256:b");
    p.runner = Box::new(fake);
    let dir = p.install.join("core/current");
    std::fs::create_dir_all(&dir).unwrap();
    let mut manifest = "name: core\nversion: 1.5.0\n".to_string();
    if let Some(m) = major {
        manifest.push_str(&format!(
            "data:\n  postgres:\n    service: postgres\n    major: {m}\n    volume: pgdata\n"
        ));
    }
    std::fs::write(dir.join("module.yaml"), manifest).unwrap();
    std::fs::create_dir_all(dir.join("infra/postgres")).unwrap();
    std::fs::write(
        dir.join("infra/postgres/volume.yml"),
        "volumes:\n  pgdata:\n    name: ${QD_POSTGRES_VOLUME:-core_pgdata}\n",
    )
    .unwrap();
    p
}

fn modules(image: &str) -> Modules {
    Modules::from([(
        "core".to_string(),
        Module {
            version: "1.5.0".into(),
            images: [("postgres".to_string(), image.to_string())].into(),
        },
    )])
}

/// A `docker` that has the default volume with PostgreSQL `data` data,
/// images saying their majors, and `free` KiB on one filesystem.
fn docker(data: &str, free: u64) -> Fake {
    let df = format!(
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vda1 100 50 {free} 50% /"
    );
    Fake::default()
        .answer(
            "volume ls --quiet --filter name=^core_pgdata$",
            Ok("core_pgdata\n"),
        )
        .answer(
            &format!("image inspect --format {{{{json .Config.Env}}}} {NEW}"),
            Ok("[\"PG_MAJOR=17\"]"),
        )
        .answer(
            &format!("image inspect --format {{{{json .Config.Env}}}} {OLD}"),
            Ok("[\"PG_MAJOR=16\"]"),
        )
        .answer("/qd-data/PG_VERSION", Ok(&format!("{data}\n")))
        .answer("du -sk /qd-data", Ok(&format!("2097152\n{df}\n")))
        .answer("df -Pk", Ok(&df))
}

#[test]
fn an_upgrade_is_planned_only_when_the_declared_major_is_newer_than_the_data() {
    let r = root("plan");
    // Declared 17, data 16, room enough: planned, names the new volume.
    let p = with(&r, Some(17), docker("16", 10 << 20));
    let plan = p.major_plan(&modules(OLD), &modules(NEW)).unwrap().unwrap();
    assert_eq!(
        (plan.from.volume.as_str(), plan.from.major),
        ("core_pgdata", 16)
    );
    assert_eq!(
        (plan.to.volume.as_str(), plan.to.major),
        ("core_pgdata_pg17", 17)
    );
    assert_eq!(
        (plan.from.image.as_str(), plan.to.image.as_str()),
        (OLD, NEW)
    );
    assert_eq!(plan.superuser, "postgres");
    assert_eq!(plan.size_kib, 2 << 20);
    // The same major: nothing.
    let p = with(&r, Some(17), docker("17", 10 << 20));
    assert_eq!(p.major_plan(&modules(NEW), &modules(NEW)).unwrap(), None);
    // No declaration: nothing.
    let p = with(&r, None, docker("16", 10 << 20));
    assert_eq!(p.major_plan(&modules(OLD), &modules(NEW)).unwrap(), None);
    // No data yet: nothing.
    let fake = Fake::default().answer("volume ls", Ok(""));
    let p = with(&r, Some(17), fake);
    assert_eq!(p.major_plan(&modules(OLD), &modules(NEW)).unwrap(), None);
    std::fs::remove_dir_all(&r).unwrap();
}

#[test]
fn an_upgrade_is_refused_before_anything_stops() {
    let r = root("refused");
    // The image contradicts the declaration.
    let p = with(&r, Some(17), docker("16", 10 << 20));
    let err = p.major_plan(&modules(OLD), &modules(OLD)).unwrap_err();
    assert_eq!(
        err,
        "the core's package declares PostgreSQL 17 but its image runs 16"
    );
    // A package whose Compose files cannot move to a new volume.
    let p = with(&r, Some(17), docker("16", 10 << 20));
    std::fs::remove_file(p.install.join("core/current/infra/postgres/volume.yml")).unwrap();
    let err = p.major_plan(&modules(OLD), &modules(NEW)).unwrap_err();
    assert!(
        err.contains("do not name PostgreSQL's volume by QD_POSTGRES_VOLUME"),
        "{err}"
    );
    // Down.
    let p = with(&r, Some(16), docker("17", 10 << 20));
    let err = p.major_plan(&modules(NEW), &modules(OLD)).unwrap_err();
    assert!(
        err.contains("PostgreSQL 17; going down to 16 is not supported"),
        "{err}"
    );
    // Not enough disk: 2 GB of data, the new copy and the dump on one disk.
    let p = with(&r, Some(17), docker("16", 3 << 20));
    let err = p.major_plan(&modules(OLD), &modules(NEW)).unwrap_err();
    assert!(
        err.starts_with("not enough disk to upgrade PostgreSQL 16 to 17: /dev/vda1 needs 5.2 GB free (the data is 2.0 GB"),
        "{err}"
    );
    std::fs::remove_dir_all(&r).unwrap();
}

fn vol(volume: &str, major: u32, image: &str) -> Vol {
    Vol {
        volume: volume.into(),
        major,
        image: image.into(),
        since: chrono::Utc::now(),
    }
}

#[test]
fn going_back_points_at_the_kept_volume_and_leaves_the_newer_one() {
    let r = root("follow");
    let p = with(&r, Some(16), Fake::default());
    // Never upgraded: nothing to follow, the .env names nothing.
    assert_eq!(p.follow_major().unwrap(), None);
    let env = p.install.join("core/.env");
    assert!(!env.exists());
    std::fs::write(
        &env,
        "POSTGRES_SUPERUSER=postgres\nQD_POSTGRES_VOLUME=core_pgdata_pg17\nIMAGE_API=x\n",
    )
    .unwrap();
    Record {
        active: Some(vol("core_pgdata_pg17", 17, NEW)),
        kept: vec![vol("core_pgdata", 16, OLD)],
        last: Some(Last {
            version: "1.5.0".into(),
            from: vol("core_pgdata", 16, OLD),
            to: vol("core_pgdata_pg17", 17, NEW),
            ended: Ended::Switched,
            detail: "PostgreSQL 16 → 17 …".into(),
            at: chrono::Utc::now(),
        }),
        ..Record::default()
    }
    .save(&p.record)
    .unwrap();
    let said = p.follow_major().unwrap().unwrap();
    assert!(
        said.starts_with("PostgreSQL went back to volume core_pgdata (16)"),
        "{said}"
    );
    let text = std::fs::read_to_string(&env).unwrap();
    assert_eq!(
        text,
        "POSTGRES_SUPERUSER=postgres\nIMAGE_API=x\nQD_POSTGRES_VOLUME=core_pgdata\n"
    );
    let rec = Record::load(&p.record).unwrap();
    assert_eq!(rec.active.unwrap().volume, "core_pgdata");
    assert!(rec.kept.is_empty());
    assert_eq!(rec.stale[0].volume, "core_pgdata_pg17");
    assert_eq!(p.major_note("1.5.0").unwrap(), said);
    assert_eq!(p.major_note("1.6.0"), None);
    // Followed again: nothing more to do.
    assert_eq!(p.follow_major().unwrap(), None);
    // A package declaring a major with no data kept: refused.
    let p = with(&r, Some(15), Fake::default());
    let err = p.follow_major().unwrap_err();
    assert!(
        err.contains("declares PostgreSQL 15 and no volume of it is kept"),
        "{err}"
    );
    std::fs::remove_dir_all(&r).unwrap();
}

#[test]
fn the_env_keeps_its_other_lines() {
    let r = root("env");
    std::fs::create_dir_all(&r).unwrap();
    let env = r.join(".env");
    std::fs::write(
        &env,
        "A=1\nQD_POSTGRES_VOLUME=x\nQD_POSTGRES_VOLUME_OTHER=y\n",
    )
    .unwrap();
    record::set_env(&env, "QD_POSTGRES_VOLUME", Some("z")).unwrap();
    assert_eq!(
        std::fs::read_to_string(&env).unwrap(),
        "A=1\nQD_POSTGRES_VOLUME_OTHER=y\nQD_POSTGRES_VOLUME=z\n"
    );
    assert_eq!(
        record::env_value(&env, "QD_POSTGRES_VOLUME").as_deref(),
        Some("z")
    );
    record::set_env(&env, "QD_POSTGRES_VOLUME", None).unwrap();
    assert_eq!(record::env_value(&env, "QD_POSTGRES_VOLUME"), None);
    std::fs::remove_dir_all(&r).unwrap();
}

fn inventory() -> Inventory {
    let json = r#"{
      "cluster": {"roles": {"app": [false, "h"]}, "members": ["a b false"],
        "databases": {"quality": ["quality", "UTF8"]}, "settings": []},
      "databases": {"quality": {
        "tables": {"public.runs": ["20000", "123"]},
        "sequences": {"public.runs_id_seq": "20000"},
        "extensions": {"plpgsql": "1.0", "pgcrypto": "1.3"},
        "objects": {"relations": {"r": 1, "S": 1}, "functions": 0, "constraints": 1,
          "triggers": 0, "policies": 0, "schemas": 1, "types": 0, "large_objects": 0,
          "default_acls": 0},
        "acl": "d1"}}}"#;
    serde_json::from_str(json).unwrap()
}

#[test]
fn the_check_names_what_differs_and_only_tells_an_extension_s_version() {
    let old = inventory();
    assert_eq!(inventory::compare(&old, &old), (vec![], vec![]));
    assert_eq!(old.totals(), (1, 20000, 1));
    let mut new = inventory();
    let db = new.databases.get_mut("quality").unwrap();
    db.tables
        .insert("public.runs".into(), ("19999".into(), "123".into()));
    db.sequences.insert("public.runs_id_seq".into(), "1".into());
    db.extensions.insert("pgcrypto".into(), "1.4".into());
    db.acl = "d2".into();
    new.cluster
        .roles
        .insert("app".into(), serde_json::json!([false, "other"]));
    let (differs, told) = inventory::compare(&old, &new);
    assert_eq!(
        differs,
        [
            "role app differs",
            "quality: table public.runs has 19999 rows, not 20000",
            "quality: sequence public.runs_id_seq differs",
            "quality: grants differ",
        ]
    );
    assert_eq!(told, ["quality: extension pgcrypto 1.3 → 1.4"]);
    let mut same_rows = inventory();
    same_rows
        .databases
        .get_mut("quality")
        .unwrap()
        .tables
        .insert("public.runs".into(), ("20000".into(), "124".into()));
    assert_eq!(
        inventory::compare(&old, &same_rows).0,
        ["quality: table public.runs's rows differ (checksum)"]
    );
}

#[test]
fn the_new_cluster_takes_template1_s_locale() {
    let libc = serde_json::json!({"encoding_name": "UTF8", "datcollate": "en_US.utf8",
        "datctype": "en_US.utf8", "datlocprovider": "c"});
    assert_eq!(
        inventory::initdb_locale(&libc).unwrap(),
        [
            "--encoding=UTF8",
            "--lc-collate=en_US.utf8",
            "--lc-ctype=en_US.utf8",
            "--locale-provider=libc"
        ]
    );
    let icu = serde_json::json!({"encoding_name": "UTF8", "datcollate": "C", "datctype": "C",
        "datlocprovider": "i", "daticulocale": "es-CO"});
    assert_eq!(
        inventory::initdb_locale(&icu).unwrap()[3..],
        ["--locale-provider=icu", "--icu-locale=es-CO"]
    );
    let unknown = serde_json::json!({"encoding_name": "UTF8", "datcollate": "C", "datctype": "C",
        "datlocprovider": "z"});
    assert!(inventory::initdb_locale(&unknown).is_err());
}

#[test]
fn the_dump_s_superuser_line_is_the_one_pg_dumpall_writes() {
    assert_eq!(
        super::steps::create_superuser_line("postgres"),
        "CREATE ROLE postgres;"
    );
    assert_eq!(
        super::steps::create_superuser_line("Admin"),
        "CREATE ROLE \"Admin\";"
    );
}
