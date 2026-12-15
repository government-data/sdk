use super::*;

const G: u64 = 1_000_000_000;

fn holder(used: u64, size: u64, backups_free: u64) -> LakeDisk {
    LakeDisk {
        machine: "lake-1".into(),
        stale: false,
        mounted: true,
        fs_bytes: Some(size),
        fs_free_bytes: Some(size - used),
        backups_bytes: Some(80 * G),
        backups_free_bytes: Some(backups_free),
    }
}

fn copy(backups_free: Option<u64>) -> LakeDisk {
    LakeDisk {
        machine: "lake-2".into(),
        stale: false,
        mounted: false,
        fs_bytes: None,
        fs_free_bytes: None,
        backups_bytes: Some(80 * G),
        backups_free_bytes: backups_free,
    }
}

fn outcome(findings: &[Finding], check: &str) -> Option<Outcome> {
    findings
        .iter()
        .find(|f| f.check == check)
        .map(|f| f.outcome)
}

#[test]
fn a_lake_with_room_passes_both() {
    let f = doctor(
        &[holder(13 * G, 30 * G, 60 * G), copy(Some(70 * G))],
        80,
        &LakePoint::None,
    );
    assert_eq!(outcome(&f, "lake disk"), Some(Outcome::Pass));
    assert_eq!(outcome(&f, "lake backup room"), Some(Outcome::Pass));
    assert!(
        f[0].detail.contains("43 % full on lake-1"),
        "{}",
        f[0].detail
    );
    assert!(
        f[1].detail.contains("least free 60.0 GB on lake-1"),
        "{}",
        f[1].detail
    );
}

#[test]
fn a_full_lake_warns_at_the_threshold() {
    let disks = [holder(24 * G, 30 * G, 60 * G)];
    let f = doctor(&disks, 80, &LakePoint::None);
    assert_eq!(outcome(&f, "lake disk"), Some(Outcome::Warn));
    assert!(
        f[0].detail.contains("80 % full on lake-1"),
        "{}",
        f[0].detail
    );
    // A lowered threshold warns earlier; a raised one passes.
    assert_eq!(
        outcome(
            &doctor(&[holder(13 * G, 30 * G, 60 * G)], 40, &LakePoint::None),
            "lake disk"
        ),
        Some(Outcome::Warn)
    );
    assert_eq!(
        outcome(&doctor(&disks, 90, &LakePoint::None), "lake disk"),
        Some(Outcome::Pass)
    );
}

#[test]
fn a_machine_without_room_for_the_dump_is_named() {
    // 13 GB in the lake: the dump needs 14.3 GB.
    let f = doctor(
        &[holder(13 * G, 30 * G, 60 * G), copy(Some(14 * G))],
        80,
        &LakePoint::None,
    );
    assert_eq!(outcome(&f, "lake backup room"), Some(Outcome::Warn));
    let d = &f
        .iter()
        .find(|f| f.check == "lake backup room")
        .unwrap()
        .detail;
    assert!(d.contains("lake-2 has 14000000000 bytes free"), "{d}");
    assert!(d.contains("needs 14300000000 bytes"), "{d}");
    assert!(!d.contains("lake-1 has"), "{d}");
}

#[test]
fn nothing_is_said_without_a_fresh_report_of_the_lake() {
    assert!(doctor(&[], 80, &LakePoint::None).is_empty());
    let mut stale = holder(13 * G, 30 * G, 1);
    stale.stale = true;
    assert!(doctor(&[stale.clone(), copy(Some(1))], 80, &LakePoint::None).is_empty());
    assert_eq!(before_update(&[stale]), Ok(()));
    // An older qd-node says no room: only the fill is told.
    let mut old = holder(13 * G, 30 * G, 1);
    old.backups_free_bytes = None;
    let f = doctor(&[old.clone()], 80, &LakePoint::None);
    assert_eq!(outcome(&f, "lake disk"), Some(Outcome::Pass));
    assert_eq!(outcome(&f, "lake backup room"), None);
    assert_eq!(before_update(&[old]), Ok(()));
    // A stale copy is not counted.
    let mut gone = copy(Some(1));
    gone.stale = true;
    let f = doctor(
        &[holder(13 * G, 30 * G, 60 * G), gone],
        80,
        &LakePoint::None,
    );
    assert_eq!(outcome(&f, "lake backup room"), Some(Outcome::Pass));
}

#[test]
fn an_update_refuses_when_the_holders_dump_would_not_fit() {
    assert_eq!(
        before_update(&[holder(13 * G, 30 * G, 15 * G), copy(Some(1))]),
        Ok(())
    );
    let why = before_update(&[holder(13 * G, 30 * G, 12 * G), copy(Some(70 * G))]).unwrap_err();
    assert!(
        why.starts_with("lake-1, which holds the lake, has 12000000000 bytes free"),
        "{why}"
    );
    assert!(why.contains("needs 14300000000"), "{why}");
    assert!(why.contains("nothing was stopped"), "{why}");
    // Only the holder dumps the lake: a copy short of room does not refuse.
    assert_eq!(
        before_update(&[holder(13 * G, 30 * G, 60 * G), copy(Some(1))]),
        Ok(())
    );
}

#[test]
fn the_threshold_variable_is_read_in_range() {
    assert_eq!(full_percent(None), 80);
    assert_eq!(full_percent(Some("40")), 40);
    assert_eq!(full_percent(Some(" 95 ")), 95);
    for bad in ["0", "101", "x", ""] {
        assert_eq!(full_percent(Some(bad)), 80, "{bad}");
    }
}

#[test]
fn the_cores_answer_reads() {
    let v = serde_json::json!([
        {"machine": "lake-1", "stale": false, "mounted": true, "fs_bytes": 100,
         "fs_free_bytes": 40, "backups_bytes": 500, "backups_free_bytes": 70},
        {"machine": "lake-2", "stale": true, "mounted": false, "fs_bytes": null,
         "fs_free_bytes": null, "backups_bytes": null, "backups_free_bytes": null}
    ]);
    let disks: Vec<LakeDisk> = serde_json::from_value(v).unwrap();
    assert_eq!(disks[0].fs_free_bytes, Some(40));
    assert!(disks[1].stale && disks[1].backups_free_bytes.is_none());
}

#[test]
fn with_a_copy_kept_apart_instead_the_dump_needs_no_room() {
    let point = LakePoint::Replica {
        machine: "lake-2".into(),
        state: "candidate".into(),
    };
    // Lake-1 has no room for a dump: not needed.
    let f = doctor(&[holder(13 * G, 30 * G, G), copy(Some(G))], 80, &point);
    assert_eq!(outcome(&f, "lake backup room"), Some(Outcome::Pass));
    assert_eq!(outcome(&f, "lake rollback point"), Some(Outcome::Pass));
    let room = f.iter().find(|f| f.check == "lake backup room").unwrap();
    assert!(room
        .detail
        .starts_with("not needed: an update keeps the lake's copy on lake-2"));
    // Kept apart outside an update: a warning.
    let apart = LakePoint::Replica {
        machine: "lake-2".into(),
        state: "apart".into(),
    };
    let f = doctor(&[holder(13 * G, 30 * G, 60 * G)], 80, &apart);
    assert_eq!(outcome(&f, "lake rollback point"), Some(Outcome::Warn));
    // Without a copy, the dump's room is checked as before.
    let dump = LakePoint::Dump("no other lake machine holds an up-to-date copy now".into());
    let f = doctor(&[holder(13 * G, 30 * G, G)], 80, &dump);
    assert_eq!(outcome(&f, "lake backup room"), Some(Outcome::Warn));
    assert_eq!(outcome(&f, "lake rollback point"), Some(Outcome::Pass));
}

#[test]
fn the_cores_rollback_point_reads() {
    let read = |v: serde_json::Value| serde_json::from_value::<PointAnswer>(v).unwrap().point();
    assert_eq!(
        read(serde_json::json!({"path": "replica", "machine": "lake-2", "state": "apart"})),
        LakePoint::Replica {
            machine: "lake-2".into(),
            state: "apart".into()
        }
    );
    assert_eq!(
        read(serde_json::json!({"path": "dump", "why": "none"})),
        LakePoint::Dump("none".into())
    );
    assert_eq!(read(serde_json::json!({"path": "none"})), LakePoint::None);
    assert_eq!(read(serde_json::json!({"path": "later"})), LakePoint::None);
}
