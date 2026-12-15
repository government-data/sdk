//! Off-host copies with a store in memory: sealed, read back, refused with
//! another key or altered, kept as the retention says.

use std::os::unix::fs::PermissionsExt;

use super::copy::{self, About};
use super::crypt::{BackupKey, OpenError};
use super::retention::{self, Remote};
use super::store::Memory;
use super::*;
use crate::doctor::Outcome;
use std::path::Path;

fn root(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("agent-offsite-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn about() -> About {
    About {
        installation: "inst-1".into(),
        platform: "1.4.0".into(),
        modules: [("core".to_string(), "1.4.0".to_string())].into(),
    }
}

/// A whole backup at `dir`: two dumps (one bigger than a part), the list,
/// a module's key in a subfolder and an empty file.
fn backup(dir: &Path) {
    std::fs::create_dir_all(dir.join("modules/core/keys/ca")).unwrap();
    std::fs::write(dir.join("globals.sql"), b"CREATE ROLE qd;\n").unwrap();
    let big: Vec<u8> = (0..2500u32).flat_map(|i| i.to_le_bytes()).collect();
    std::fs::write(dir.join("government_data.dump"), &big).unwrap();
    std::fs::write(dir.join("orchestrator.dump"), b"PGDMP small").unwrap();
    std::fs::write(dir.join("modules/core/keys/ca/ca.key"), b"-----KEY-----").unwrap();
    std::fs::set_permissions(
        dir.join("modules/core/keys/ca/ca.key"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    std::fs::write(dir.join("modules.json"), b"").unwrap();
    std::fs::write(dir.join("databases"), b"orchestrator\ngovernment_data\n").unwrap();
}

#[test]
fn a_key_reads_back_from_its_text_and_has_a_stable_id() {
    let k = BackupKey::generate();
    let again = BackupKey::parse(&format!("  {}\n", k.text())).unwrap();
    assert_eq!(k, again);
    assert_eq!(k.id(), again.id());
    assert_eq!(k.id().len(), 16);
    assert!(!format!("{k:?}").contains(&k.text()[6..]));
    assert!(BackupKey::parse("qdbk1:short").is_err());
    assert!(BackupKey::parse("nope").is_err());
}

#[test]
fn a_sealed_object_opens_only_with_its_key_under_its_name() {
    let k = BackupKey::generate();
    let sealed = k.seal("b/data/000000.qdb", b"rows");
    assert_ne!(&sealed[16..], b"rows");
    assert_eq!(k.open("b/data/000000.qdb", &sealed).unwrap(), b"rows");
    // Moved to another name.
    assert_eq!(
        k.open("b/data/000001.qdb", &sealed).unwrap_err(),
        OpenError::Altered
    );
    // A byte changed.
    let mut bad = sealed.clone();
    let last = bad.len() - 1;
    bad[last] ^= 1;
    assert_eq!(
        k.open("b/data/000000.qdb", &bad).unwrap_err(),
        OpenError::Altered
    );
    // Another key: named by its id before anything is decrypted.
    let other = BackupKey::generate();
    assert_eq!(
        other.open("b/data/000000.qdb", &sealed).unwrap_err(),
        OpenError::OtherKey(k.id())
    );
    assert_eq!(k.open("x", b"plain").unwrap_err(), OpenError::NotSealed);
}

#[test]
fn a_backup_goes_up_sealed_in_parts_and_comes_back_whole() {
    let r = root("roundtrip");
    let src = r.join("20261209T010203004Z");
    backup(&src);
    let store = Memory::default();
    let key = BackupKey::generate();
    let c = copy::upload(
        &store,
        &key,
        "qd/x",
        &src,
        "20261209T010203004Z",
        &about(),
        4096,
    )
    .unwrap();
    assert_eq!(c.files, 6);
    // 10000 bytes in 4096-byte parts: 3; the five others one each; the
    // manifest.
    assert_eq!(c.objects, 3 + 5 + 1);
    let objects = store.objects.borrow().clone();
    assert!(objects.contains_key("qd/x/20261209T010203004Z/manifest.qdb"));
    // No file name and no clear byte reaches the target.
    for (k, v) in &objects {
        assert!(!k.contains("dump") && !k.contains("ca.key"), "{k}");
        assert!(!v.windows(6).any(|w| w == b"PGDMP "), "{k}");
        assert!(!v.windows(5).any(|w| w == b"-----"), "{k}");
    }
    let dest = r.join("back");
    let m = copy::download(&store, &key, "qd/x", "20261209T010203004Z", &dest).unwrap();
    assert_eq!(m.platform, "1.4.0");
    assert_eq!(m.key_id, key.id());
    for f in [
        "globals.sql",
        "government_data.dump",
        "orchestrator.dump",
        "modules/core/keys/ca/ca.key",
        "modules.json",
        "databases",
    ] {
        assert_eq!(
            std::fs::read(dest.join(f)).unwrap(),
            std::fs::read(src.join(f)).unwrap(),
            "{f}"
        );
    }
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dest.join("modules/core/keys/ca/ca.key")), 0o600);
    assert_eq!(mode(&dest), 0o700);
}

#[test]
fn a_wrong_key_a_missing_or_altered_part_and_a_cut_copy_are_refused() {
    let r = root("refused");
    let src = r.join("20261209T010203004Z");
    backup(&src);
    let store = Memory::default();
    let key = BackupKey::generate();
    copy::upload(
        &store,
        &key,
        "p",
        &src,
        "20261209T010203004Z",
        &about(),
        4096,
    )
    .unwrap();

    let other = BackupKey::generate();
    let err = copy::download(&store, &other, "p", "20261209T010203004Z", &r.join("a")).unwrap_err();
    assert!(
        err.contains(&key.id()) && err.contains("qd backup key import"),
        "{err}"
    );
    assert!(!r.join("a").exists());

    // Two parts swapped: each is sealed under its own name.
    let (p1, p2) = (
        "p/20261209T010203004Z/data/000001.qdb",
        "p/20261209T010203004Z/data/000002.qdb",
    );
    let (a, b) = {
        let o = store.objects.borrow();
        (o[p1].clone(), o[p2].clone())
    };
    store.objects.borrow_mut().insert(p1.into(), b.clone());
    store.objects.borrow_mut().insert(p2.into(), a.clone());
    let err = copy::download(&store, &key, "p", "20261209T010203004Z", &r.join("b")).unwrap_err();
    assert!(err.contains("altered or moved"), "{err}");
    assert!(!r.join("b").exists());
    store.objects.borrow_mut().insert(p1.into(), a);
    store.objects.borrow_mut().remove(p2);
    let err = copy::download(&store, &key, "p", "20261209T010203004Z", &r.join("c")).unwrap_err();
    assert!(err.contains("missing"), "{err}");

    // Without its manifest a copy is not whole.
    store
        .objects
        .borrow_mut()
        .remove("p/20261209T010203004Z/manifest.qdb");
    let err = copy::download(&store, &key, "p", "20261209T010203004Z", &r.join("d")).unwrap_err();
    assert!(err.contains("no whole off-host copy"), "{err}");
    let all = retention::remotes(&store, "p").unwrap();
    assert_eq!(all.len(), 1);
    assert!(!all[0].whole);
}

#[test]
fn a_backup_that_is_not_whole_is_not_copied() {
    let r = root("not-whole");
    let src = r.join("20261209T010203004Z");
    backup(&src);
    std::fs::remove_file(src.join("databases")).unwrap();
    let store = Memory::default();
    let err = copy::upload(
        &store,
        &BackupKey::generate(),
        "p",
        &src,
        "20261209T010203004Z",
        &about(),
        4096,
    )
    .unwrap_err();
    assert!(err.contains("not a whole backup"), "{err}");
    assert!(store.objects.borrow().is_empty());
}

fn remote(name: &str, whole: bool) -> Remote {
    Remote {
        name: name.into(),
        whole,
        objects: vec![format!("p/{name}/data/000000.qdb")],
    }
}

fn at(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

#[test]
fn retention_keeps_the_newest_by_count_and_by_age_and_always_one() {
    let all = vec![
        remote("20261101T000000000Z", true),
        remote("20261201T000000000Z", true),
        remote("20261205T000000000Z", false),
        remote("20261207T000000000Z", true),
        remote("20261208T000000000Z", true),
        remote("20261209T000000000Z", false),
    ];
    let now = at("2026-12-09T12:00:00Z");
    let names = |v: Vec<&Remote>| v.into_iter().map(|r| r.name.clone()).collect::<Vec<_>>();
    // Two kept: the two oldest whole ones go, and the cut one of 12-05;
    // the cut one of today may still be uploading.
    assert_eq!(
        names(retention::expired(&all, now, 2, 0)),
        [
            "20261101T000000000Z",
            "20261201T000000000Z",
            "20261205T000000000Z"
        ]
    );
    // 30 days: only 11-01 is too old.
    assert_eq!(
        names(retention::expired(&all, now, 0, 30)),
        ["20261101T000000000Z", "20261205T000000000Z"]
    );
    // Never the newest whole one, however old.
    let old = vec![remote("20250101T000000000Z", true)];
    assert!(retention::expired(&old, now, 1, 1).is_empty());
    // Both limits off: nothing is deleted (the bucket's own rules keep).
    assert!(retention::expired(&all, now, 0, 0).is_empty());
}

#[test]
fn prune_deletes_every_object_of_an_expired_copy() {
    let r = root("prune");
    let store = Memory::default();
    let key = BackupKey::generate();
    for name in [
        "20261201T000000000Z",
        "20261208T000000000Z",
        "20261209T000000000Z",
    ] {
        let src = r.join(name);
        backup(&src);
        copy::upload(&store, &key, "p", &src, name, &about(), 1 << 20).unwrap();
    }
    let gone = retention::prune(&store, "p", at("2026-12-09T12:00:00Z"), 2, 0).unwrap();
    assert_eq!(gone, ["20261201T000000000Z"]);
    assert!(!store
        .objects
        .borrow()
        .keys()
        .any(|k| k.contains("20261201")));
    let left: Vec<String> = retention::remotes(&store, "p")
        .unwrap()
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(left, ["20261208T000000000Z", "20261209T000000000Z"]);
}

#[test]
fn a_target_reads_back_from_its_file_and_never_prints_its_secret() {
    let mut t = Target::new("entity-backups", "AKIDEXAMPLE", "s3cr\"et");
    t.endpoint = Some("http://127.0.0.1:9000".into());
    t.prefix = "qd/confiar".into();
    let again = Target::parse(&t.to_toml()).unwrap();
    assert_eq!(t, again);
    assert!(!format!("{t:?}").contains("s3cr"));
    assert_eq!(
        t.describe(),
        "s3://entity-backups/qd/confiar at http://127.0.0.1:9000"
    );
    assert!(Target::parse(
        "bucket = \"Bad_Bucket\"\naccess_key_id=\"a\"\nsecret_access_key=\"b\"\n"
    )
    .is_err());
    assert!(Target::parse(
        "bucket = \"ok-bucket\"\naccess_key_id=\"a\"\nsecret_access_key=\"b\"\nprefix=\"../x\"\n"
    )
    .is_err());
    assert!(Target::parse("bucket = \"ok-bucket\"\naccess_key_id=\"a\"\nsecret_access_key=\"b\"\nendpoint=\"ftp://x\"\n").is_err());
}

/// An installation's paths with a record, a target and a key.
fn installation(name: &str) -> (Paths, Target, BackupKey) {
    let r = root(name);
    let paths = Paths::under(&r);
    let record = paths.installed_record();
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(
        &record,
        r#"{"version":"1.4.0","modules":{"core":{"version":"1.4.0","images":{}}},"order":["core"]}"#,
    )
    .unwrap();
    let t = Target::new("entity-backups", "AKID", "secret");
    write_secret(&target_file(&paths), t.to_toml().as_bytes()).unwrap();
    let (key, made) = key_or_new(&paths).unwrap();
    assert!(made);
    (paths, t, key)
}

#[test]
fn sync_copies_each_whole_backup_once_newest_first_and_applies_retention() {
    let (paths, mut t, key) = installation("sync");
    t.keep = 2;
    t.keep_days = 0;
    let now = Utc::now();
    let names: Vec<String> = (1..=3)
        .map(|h| {
            (now - chrono::Duration::hours(h))
                .format(crate::postgres::NAME)
                .to_string()
        })
        .collect();
    for n in &names {
        backup(&paths.backups_dir().join(n));
    }
    // One cut short: not copied.
    std::fs::create_dir_all(paths.backups_dir().join("20200101T000000000Z")).unwrap();
    let store = Memory::default();
    let mut state = State::default();
    let lines = sync(&paths, &t, &key, &store, &mut state, now).unwrap();
    // The newest two copied (newest first); the oldest, which keep 2 would
    // delete at once, not uploaded.
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains(&names[0]), "{lines:?}");
    assert!(lines[1].contains(&names[1]), "{lines:?}");
    assert_eq!(state.copied.len(), 2);
    assert!(!state.copied.contains_key(&names[2]));
    // Again: nothing to do.
    assert!(sync(&paths, &t, &key, &store, &mut state, now)
        .unwrap()
        .is_empty());
    // Keep 1: the older copy removed, remembered as removed, not copied
    // again.
    t.keep = 1;
    let lines = sync(&paths, &t, &key, &store, &mut state, now).unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("removed") && lines[0].contains(&names[1]));
    assert!(state.removed.contains(&names[1]));
    assert!(!state.copied.contains_key(&names[1]));
    assert!(sync(&paths, &t, &key, &store, &mut state, now)
        .unwrap()
        .is_empty());
    t.keep = 2;
    // The target down: an error, nothing remembered as copied.
    *store.down.borrow_mut() = Some("connection refused".into());
    let n = (now - chrono::Duration::minutes(1))
        .format(crate::postgres::NAME)
        .to_string();
    backup(&paths.backups_dir().join(&n));
    assert!(sync(&paths, &t, &key, &store, &mut state, now)
        .unwrap_err()
        .contains("connection refused"));
    assert!(!state.copied.contains_key(&n));
}

#[test]
fn doctor_warns_without_a_target_when_stale_or_unreachable() {
    let r = root("doctor-none");
    let paths = Paths::under(&r);
    let open: Open<'_> = &|_| Ok(Box::new(Memory::default()));
    let f = doctor_with(&paths, Utc::now(), open);
    assert_eq!(f[0].outcome, Outcome::Warn, "{f:?}");
    assert!(f[1].detail.contains("lake machine is approved"), "{f:?}");

    let (paths, _t, key) = installation("doctor");
    let now = Utc::now();
    let old = (now - chrono::Duration::hours(50))
        .format(crate::postgres::NAME)
        .to_string();
    backup(&paths.backups_dir().join(&old));
    let store = std::rc::Rc::new(Memory::default());
    copy::upload(
        store.as_ref(),
        &key,
        "government-data",
        &paths.backups_dir().join(&old),
        &old,
        &about(),
        1 << 20,
    )
    .unwrap();
    struct Shared(std::rc::Rc<Memory>);
    impl store::Store for Shared {
        fn put(&self, k: &str, b: Vec<u8>) -> Result<(), String> {
            self.0.put(k, b)
        }
        fn get(&self, k: &str) -> Result<Option<Vec<u8>>, String> {
            self.0.get(k)
        }
        fn list(&self, p: &str) -> Result<Vec<String>, String> {
            self.0.list(p)
        }
        fn delete(&self, k: &str) -> Result<(), String> {
            self.0.delete(k)
        }
    }
    let s = store.clone();
    let open = move |_: &Target| -> Result<Box<dyn store::Store>, String> {
        Ok(Box::new(Shared(s.clone())))
    };
    let f = doctor_with(&paths, now, &open);
    let by = |c: &str| f.iter().find(|x| x.check == c).unwrap().clone();
    assert_eq!(by("backups").outcome, Outcome::Warn, "{f:?}");
    assert_eq!(by("off-host backups").outcome, Outcome::Warn, "{f:?}");
    assert!(by("off-host backups").detail.contains("50 h old"), "{f:?}");
    assert_eq!(by("recovery kit").outcome, Outcome::Warn);

    // Fresh, and a kit written that reaches them: all pass.
    let new = now.format(crate::postgres::NAME).to_string();
    backup(&paths.backups_dir().join(&new));
    copy::upload(
        store.as_ref(),
        &key,
        "government-data",
        &paths.backups_dir().join(&new),
        &new,
        &about(),
        1 << 20,
    )
    .unwrap();
    let mut st = State::load(&paths);
    st.kit = Some(kit::Exported {
        at: now,
        fingerprint: kit::current_fingerprint(&paths).unwrap(),
        certificate_until: Some(now + chrono::Duration::days(300)),
        certificate_serial: None,
    });
    st.save(&paths).unwrap();
    let f = doctor_with(&paths, now, &open);
    assert!(f.iter().all(|x| x.outcome == Outcome::Pass), "{f:?}");

    // The kit's certificate ends soon, or a target changed: written again.
    st.kit.as_mut().unwrap().certificate_until = Some(now + chrono::Duration::days(10));
    st.save(&paths).unwrap();
    let f = doctor_with(&paths, now, &open);
    assert_eq!(by_in(&f, "recovery kit").outcome, Outcome::Warn, "{f:?}");
    st.kit.as_mut().unwrap().certificate_until = None;
    st.kit.as_mut().unwrap().fingerprint = "other".into();
    st.save(&paths).unwrap();
    let f = doctor_with(&paths, now, &open);
    assert!(
        by_in(&f, "recovery kit")
            .detail
            .contains("no longer reaches"),
        "{f:?}"
    );

    // Unreachable.
    *store.down.borrow_mut() = Some("dns error".into());
    let f = doctor_with(&paths, now, &open);
    let off = f.iter().find(|x| x.check == "off-host backups").unwrap();
    assert_eq!(off.outcome, Outcome::Warn);
    assert!(off.detail.contains("does not answer") && off.detail.contains("dns error"));
}

fn by_in(f: &[crate::doctor::Finding], c: &str) -> crate::doctor::Finding {
    f.iter().find(|x| x.check == c).unwrap().clone()
}

#[test]
fn a_copy_of_another_version_or_other_modules_is_refused() {
    let m = copy::Manifest {
        format: 1,
        name: "20261209T010203004Z".into(),
        created: Utc::now(),
        installation: "inst-1".into(),
        platform: "1.4.0".into(),
        modules: [("core".to_string(), "1.4.0".to_string())].into(),
        key_id: "x".into(),
        files: Vec::new(),
    };
    assert!(remote_restore::check_versions(&m, &about()).is_ok());
    let mut newer = about();
    newer.platform = "1.4.2".into();
    let err = remote_restore::check_versions(&m, &newer).unwrap_err();
    assert!(err.contains("install.sh --version 1.4.0"), "{err}");
    let mut more = about();
    more.modules.insert("docs".into(), "0.8.3".into());
    assert!(remote_restore::check_versions(&m, &more)
        .unwrap_err()
        .contains("qd module add|remove"));
}

#[test]
fn the_core_one_shots_run_as_install_sh_runs_them() {
    let cmd = remote_restore::oneshot(
        Path::new("/opt/government-data"),
        "app-machine",
        &["--name", "qd-master", "--dir", "/run/qd-node"],
    );
    assert_eq!(
        cmd.line(),
        "docker compose --project-name core --env-file /opt/government-data/core/.env \
         --file /opt/government-data/core/current/infra/postgres/docker-compose.yml \
         --file /opt/government-data/core/current/infra/postgres/tls.yml \
         --file /opt/government-data/core/current/infra/postgres/app-machine.yml \
         --profile app-machine run --rm --no-deps app-machine --name qd-master --dir /run/qd-node"
    );
}

#[test]
fn a_new_servers_volumes_are_made_with_their_names_and_labels_then_filled() {
    use crate::command::fake::Fake;
    use crate::installation_files::VolumeName;
    use crate::module_data::Piece;
    let dir = root("volumes");
    let pieces = vec![
        Piece::Volume {
            module: "quality".into(),
            service: "dolt".into(),
            path: "/var/lib/dolt".into(),
            file: "modules/quality/volumes/dolt-data.tar".into(),
        },
        Piece::Volume {
            module: "observability".into(),
            service: "grafana".into(),
            path: "/var/lib/grafana".into(),
            file: "modules/observability/volumes/grafana-data.tar".into(),
        },
        Piece::Key {
            module: "core".into(),
            path: ".env".into(),
            file: "modules/core/keys/.env".into(),
        },
    ];
    std::fs::write(
        dir.join(crate::module_data::LIST),
        serde_json::to_vec(&pieces).unwrap(),
    )
    .unwrap();
    let names = vec![VolumeName {
        module: "quality".into(),
        service: "dolt".into(),
        path: "/var/lib/dolt".into(),
        name: "quality_dolt-data".into(),
        labels: [
            (
                "com.docker.compose.project".to_string(),
                "quality".to_string(),
            ),
            (
                "com.docker.compose.volume".to_string(),
                "dolt-data".to_string(),
            ),
        ]
        .into(),
        file: "modules/quality/volumes/dolt-data.tar".into(),
    }];
    std::fs::write(
        dir.join(crate::installation_files::VOLUMES),
        serde_json::to_vec(&names).unwrap(),
    )
    .unwrap();
    // Neither volume is there yet.
    let fake = Fake::default().answer("volume inspect", Err("no such volume"));
    let n = remote_restore::restore_volumes(&dir, "r/busybox@sha256:b", &fake).unwrap();
    assert_eq!(n, 2);
    let lines = fake.lines();
    assert!(lines.iter().any(|l| l.contains(
        "volume create --label com.docker.compose.project=quality --label com.docker.compose.volume=dolt-data quality_dolt-data"
    )), "{lines:?}");
    // Not listed by name (a backup of an older agent): Compose's name.
    assert!(
        lines.iter().any(|l| l
            .contains("--label com.docker.compose.volume=grafana-data observability_grafana-data")),
        "{lines:?}"
    );
    let extract = fake
        .ran
        .borrow()
        .iter()
        .find(|c| {
            c.line()
                .contains("quality_dolt-data:/var/lib/dolt --entrypoint tar")
        })
        .cloned()
        .unwrap();
    assert!(
        extract.line().contains("--interactive"),
        "{}",
        extract.line()
    );
    assert!(
        extract.line().ends_with("-x -f - -C /var/lib"),
        "{}",
        extract.line()
    );
    assert_eq!(
        extract.stdin.as_deref(),
        Some(dir.join("modules/quality/volumes/dolt-data.tar").as_path())
    );
    assert!(lines.iter().any(
        |l| l.contains("--entrypoint find r/busybox@sha256:b /var/lib/grafana -mindepth 1 -delete")
    ));
}

#[test]
fn the_copy_already_on_this_server_is_taken_once_checked_against_the_targets_manifest() {
    let (paths, t, key) = installation("latest-here");
    let store = Memory::default();
    let name = "20261210T181205959Z";
    let dir = paths.backups_dir().join(name);
    backup(&dir);
    let mut a = about();
    a.installation = "inst-1".into();
    copy::upload(&store, &key, &t.prefix, &dir, name, &a, 4096).unwrap();
    // `latest` is that copy, and it is here: taken without reading it again.
    let latest = remote_restore::resolve(&store, &t.prefix, "latest").unwrap();
    assert_eq!(latest, name);
    let parts_before = store.objects.borrow().len();
    store
        .objects
        .borrow_mut()
        .retain(|k, _| !k.contains("/data/"));
    let (back, m) = remote_restore::fetch(&paths, &t, &key, &store, &latest, false).unwrap();
    assert_eq!(back, dir);
    assert_eq!(m.name, name);
    assert!(
        parts_before > store.objects.borrow().len(),
        "no part was needed"
    );
    // A file here that is not the copy's: refused, nothing changed.
    std::fs::write(dir.join("orchestrator.dump"), b"PGDMP other").unwrap();
    let e = remote_restore::fetch(&paths, &t, &key, &store, name, false).unwrap_err();
    assert!(
        e.contains("not the target's copy") && e.contains("orchestrator.dump"),
        "{e}"
    );
    // Another key cannot open the manifest: refused before anything.
    let other = BackupKey::generate();
    assert!(remote_restore::fetch(&paths, &t, &other, &store, name, false).is_err());
}

#[test]
fn a_restore_on_another_address_asks_once_for_the_joined_machines_repoint() {
    use super::remote_restore::{moved, Restoring};
    let r = root("moved");
    let paths = Paths::under(&r);
    // No restore under way: nothing.
    assert!(moved(&paths).unwrap().is_empty());
    let state = Restoring {
        name: "20261210T000000000Z".into(),
        platform: "1.4.0".into(),
        installation: "inst-1".into(),
        from: "lake".into(),
        step: "databases".into(),
    };
    std::fs::create_dir_all(Restoring::file(&paths).parent().unwrap()).unwrap();
    std::fs::write(Restoring::file(&paths), serde_json::to_vec(&state).unwrap()).unwrap();
    std::fs::write(
        kit::imported_file(&paths),
        br#"{"address":"10.80.0.10","machine_name":"qd-master"}"#,
    )
    .unwrap();
    let env = paths.install_dir().join("core/.env");
    std::fs::create_dir_all(env.parent().unwrap()).unwrap();
    // The same address: nothing to do.
    std::fs::write(
        &env,
        "INTERNAL_DOMAIN=qd-master\nQD_CORE_ADDRESS=10.80.0.10\n",
    )
    .unwrap();
    assert!(moved(&paths).unwrap().is_empty());
    // Another: the commands once (no agent.toml here, so no list: the
    // command for every machine), then nothing.
    std::fs::write(
        &env,
        "INTERNAL_DOMAIN=qd-master\nQD_CORE_ADDRESS=10.80.0.20\n",
    )
    .unwrap();
    let lines = moved(&paths).unwrap();
    assert!(lines[0].contains("this master is at 10.80.0.20, the lost one was at 10.80.0.10"));
    assert!(
        lines[1].contains("sudo qd-node repoint 10.80.0.20"),
        "{lines:?}"
    );
    assert!(moved(&paths).unwrap().is_empty(), "asked once");
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn a_copy_sealed_with_a_kept_key_opens_with_it_and_names_it() {
    let r = root("kept-key");
    let src = r.join("20261209T010203004Z");
    backup(&src);
    let store = Memory::default();
    let old = BackupKey::generate();
    copy::upload(
        &store,
        &old,
        "p",
        &src,
        "20261209T010203004Z",
        &about(),
        4096,
    )
    .unwrap();
    let current = BackupKey::generate();
    let (m, with) = copy::download_any(
        &store,
        &current,
        &[BackupKey::generate(), old.clone()],
        "p",
        "20261209T010203004Z",
        &r.join("a"),
    )
    .unwrap();
    assert_eq!(with, copy::OpenedWith::Kept(old.id()));
    assert!(!m.files.is_empty());
    // Sealed with the server's key: the current one says so.
    let (_, with) = copy::download_any(
        &store,
        &old,
        std::slice::from_ref(&current),
        "p",
        "20261209T010203004Z",
        &r.join("b"),
    )
    .unwrap();
    assert_eq!(with, copy::OpenedWith::Current);
    // No key opens it: the first error, and the kept ones tried by id.
    let stray = BackupKey::generate();
    let err = copy::download_any(
        &store,
        &current,
        std::slice::from_ref(&stray),
        "p",
        "20261209T010203004Z",
        &r.join("c"),
    )
    .unwrap_err();
    assert!(
        err.contains(&old.id()) && err.contains(&stray.id()),
        "{err}"
    );
    assert!(!err.contains(&stray.text()), "never the key itself");
    assert!(!r.join("c").exists());
}

#[test]
fn the_kept_keys_are_the_files_beside_the_key_that_are_what_they_say() {
    let r = root("kept-files");
    let paths = Paths::under(&r);
    let dir = super::config_dir(&paths);
    std::fs::create_dir_all(&dir).unwrap();
    let a = BackupKey::generate();
    let b = BackupKey::generate();
    std::fs::write(dir.join(format!("backup.key.{}", a.id())), a.text()).unwrap();
    // Named for another key: left out.
    std::fs::write(dir.join("backup.key.0123456789abcdef"), b.text()).unwrap();
    std::fs::write(dir.join("backup.key.junk"), "nothing").unwrap();
    assert_eq!(super::kept_keys(&paths), vec![a]);
}
