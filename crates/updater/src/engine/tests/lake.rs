//! The DRBD lake during an update (the user's ruling of 2026-12-13): a copy
//! up to date is kept apart instead of a dump, reconnected when it ends,
//! taking the lake back when the backup is restored, left apart when it
//! goes critical; without such a copy the lake is dumped, its room checked.

use super::*;

fn replica(machine: &str, state: &str) -> Result<LakePoint, String> {
    Ok(LakePoint::Replica {
        machine: machine.into(),
        state: state.into(),
    })
}

/// The lake's volume, called in sync by the core (a copy may be kept apart).
fn lake_in_sync(f: &Fake, times: usize) {
    *f.replicas.borrow_mut() = (0..times)
        .map(|_| {
            Ok(vec![Replica {
                module: "lake-rustfs".into(),
                volume: "rustfs-data".into(),
                state: ReplicaState::InSync,
            }])
        })
        .collect();
}

/// The lake calls, without the update's id.
fn lake_calls(f: &Fake) -> Vec<String> {
    f.calls
        .borrow()
        .iter()
        .filter_map(|c| c.strip_prefix("lake:"))
        .map(|c| c.split(':').next().unwrap_or_default().to_string())
        .collect()
}

fn detail(s: &State) -> String {
    s.last.as_ref().unwrap().detail.clone()
}

#[test]
fn with_a_copy_up_to_date_it_is_kept_apart_not_dumped_and_reconnected_after() {
    let f = Fake::new();
    *f.lake_point.borrow_mut() = Some(LakePoint::Replica {
        machine: "lake-2".into(),
        state: "candidate".into(),
    });
    lake_in_sync(&f, 3);
    *f.lake.borrow_mut() = vec![
        replica("lake-2", "asked"),
        replica("lake-2", "asked"),
        replica("lake-2", "apart"),
        replica("lake-2", "released"),
    ]
    .into();
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);

    assert_eq!(s.installed_version, "1.3.0");
    assert!(f.did("role_backup_room:apart"), "no room asked for a dump");
    assert!(
        !f.did("dump:lake-rustfs:rustfs-data"),
        "the lake is not dumped"
    );
    assert_eq!(lake_calls(&f), ["set_aside", "read", "read", "release"]);
    in_order(&f, &["maintenance:on", "back_up", "start:1.3.0"]);
    let id = f
        .calls
        .borrow()
        .iter()
        .find_map(|c| c.strip_prefix("lake:set_aside:").map(str::to_string))
        .unwrap();
    assert!(id.starts_with("update-1.3.0-"), "{id}");
    assert!(f.did(&format!("lake:release:{id}")), "the same id");
    assert!(
        detail(&s).ends_with(
            "\nLake: the copy on lake-2 was kept apart during the update and reconnected \
             after it; no dump was taken."
        ),
        "{}",
        detail(&s)
    );
    assert!(s.lake.is_none(), "nothing kept once it ended");
}

#[test]
fn with_no_copy_up_to_date_the_lake_is_dumped_and_its_room_checked() {
    let f = Fake::new();
    *f.lake_point.borrow_mut() = Some(LakePoint::Dump("no other copy".into()));
    // In sync before (a copy was up to date), none at the backup.
    lake_in_sync(&f, 3);
    *f.lake.borrow_mut() = vec![Ok(LakePoint::Dump(
        "no other lake machine holds an up-to-date copy now".into(),
    ))]
    .into();
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);

    assert_eq!(s.installed_version, "1.3.0");
    assert!(f.did("dump:lake-rustfs:rustfs-data"), "dumped");
    assert_eq!(
        f.calls
            .borrow()
            .iter()
            .filter(|c| *c == "role_backup_room")
            .count(),
        2,
        "before maintenance and before the dump"
    );
    assert!(detail(&s).ends_with(
        "\nLake: dumped on the machine holding it before the update (no other lake machine \
         holds an up-to-date copy now)."
    ));
}

#[test]
fn a_copy_that_does_not_go_apart_is_released_and_the_lake_dumped() {
    let f = Fake::new();
    lake_in_sync(&f, 3);
    *f.lake.borrow_mut() = vec![replica("lake-2", "asked"), replica("lake-2", "lost")].into();
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);

    assert_eq!(s.installed_version, "1.3.0");
    assert_eq!(&lake_calls(&f)[..3], ["set_aside", "read", "release"]);
    assert!(f.did("dump:lake-rustfs:rustfs-data"));
    assert!(detail(&s).contains("(the copy on lake-2 did not go apart (lost))"));
}

#[test]
fn no_room_for_the_dump_fails_the_backup_and_nothing_changes() {
    let f = Fake::new();
    lake_in_sync(&f, 3);
    *f.lake.borrow_mut() = vec![Ok(LakePoint::Dump("no copy".into()))].into();
    let mut s = State::new("1.2.0");
    // Room before maintenance (a copy was to be kept apart), none after.
    *f.lake_point.borrow_mut() = Some(LakePoint::Replica {
        machine: "lake-2".into(),
        state: "candidate".into(),
    });
    f.fails.borrow_mut().insert("room");
    run(&f, &mut s, Who::Person);

    assert_eq!(s.installed_version, "1.2.0");
    assert!(!f.did("back_up"));
    let d = detail(&s);
    assert!(
        d.starts_with("not updated: the backup failed (no room for a role backup: lake-1"),
        "{d}"
    );
    assert!(!d.contains("Lake:"), "nothing was dumped");
    assert!(!f.maintenance.get());
}

#[test]
fn a_restored_backup_takes_the_lake_back_from_the_copy_first() {
    let f = Fake::new()
        .failing("healthy:1.3.0")
        .failing("healthy:previous");
    lake_in_sync(&f, 3);
    *f.lake.borrow_mut() = vec![
        replica("lake-2", "asked"),
        replica("lake-2", "apart"),
        replica("lake-2", "reverting"),
        replica("lake-2", "reverting"),
        replica("lake-2", "reverted"),
        replica("lake-2", "reverted"),
    ]
    .into();
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);

    assert_eq!(s.last.as_ref().unwrap().kind, OutcomeKind::Restored);
    assert_eq!(
        lake_calls(&f),
        ["set_aside", "read", "revert", "read", "read", "release"]
    );
    let revert = f
        .calls
        .borrow()
        .iter()
        .position(|c| c.starts_with("lake:revert:"))
        .unwrap();
    let restore = f
        .calls
        .borrow()
        .iter()
        .position(|c| c == "restore:/backups/government-data-1")
        .unwrap();
    let pos = |name: &str| f.calls.borrow().iter().position(|c| c == name).unwrap();
    assert!(restore < pos("start_core"), "the database first");
    assert!(pos("start_core") < revert, "then the core alone");
    let started = f
        .calls
        .borrow()
        .iter()
        .rposition(|c| c.starts_with("start:"))
        .unwrap();
    assert!(revert < started, "the lake before the other modules");
    assert!(
        revert < pos("lake_moved") && pos("lake_moved") < started,
        "the modules' names follow the lake before they start"
    );
    assert!(detail(&s)
        .contains("\nLake: put back from the copy on lake-2, kept apart before the update."));
    assert!(s.lake.is_none());
}

#[test]
fn a_copy_that_does_not_take_the_lake_back_goes_critical_and_stays_apart() {
    let f = Fake::new()
        .failing("healthy:1.3.0")
        .failing("healthy:previous");
    lake_in_sync(&f, 3);
    *f.lake.borrow_mut() = vec![
        replica("lake-2", "asked"),
        replica("lake-2", "apart"),
        Err("the core did not answer".into()),
    ]
    .into();
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);

    assert_eq!(s.last.as_ref().unwrap().kind, OutcomeKind::Critical);
    let calls = f.calls.borrow().clone();
    let restore = calls
        .iter()
        .position(|c| c == "restore:/backups/government-data-1")
        .expect("the database is restored first");
    assert!(
        !calls[restore..].iter().any(|c| c.starts_with("start:")),
        "no module but the core starts without the lake"
    );
    assert!(!lake_calls(&f).contains(&"release".to_string()));
    assert!(detail(&s).contains(
        "\nLake: the copy on lake-2 is still kept apart as it was before the update; qd \
         restore puts it back."
    ));
    assert_eq!(s.lake.as_ref().unwrap().machine.as_deref(), Some("lake-2"));
}

#[test]
fn going_back_on_the_same_database_reconnects_the_copy() {
    let f = Fake::new().failing("healthy:1.3.0");
    lake_in_sync(&f, 3);
    *f.lake.borrow_mut() = vec![
        replica("lake-2", "asked"),
        replica("lake-2", "apart"),
        replica("lake-2", "released"),
    ]
    .into();
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);

    assert_eq!(s.last.as_ref().unwrap().kind, OutcomeKind::RolledBack);
    assert_eq!(lake_calls(&f), ["set_aside", "read", "release"]);
    assert!(detail(&s).contains("reconnected after it; no dump was taken."));
}

#[test]
fn a_lake_not_under_drbd_changes_nothing() {
    let f = Fake::new();
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    assert_eq!(s.installed_version, "1.3.0");
    assert_eq!(lake_calls(&f), ["set_aside"]);
    assert!(!detail(&s).contains("Lake:"));
}

#[test]
fn a_core_still_starting_is_asked_again_to_put_the_lake_back() {
    let f = Fake::new()
        .failing("healthy:1.3.0")
        .failing("healthy:previous");
    lake_in_sync(&f, 3);
    *f.lake.borrow_mut() = vec![
        replica("lake-2", "asked"),
        replica("lake-2", "apart"),
        // The core just started on its restored database: its proxy has
        // no route yet (404, read as no point), then it does not answer.
        Ok(LakePoint::None),
        Err("connection refused".into()),
        // It answers, but the copy's report it holds is the backup's.
        replica("lake-2", "apart"),
        replica("lake-2", "reverting"),
        replica("lake-2", "reverted"),
        replica("lake-2", "reverted"),
    ]
    .into();
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);

    assert_eq!(s.last.as_ref().unwrap().kind, OutcomeKind::Restored);
    assert_eq!(
        lake_calls(&f),
        [
            "set_aside",
            "read",
            "revert",
            "revert",
            "revert",
            "revert",
            "read",
            "release"
        ]
    );
    assert!(detail(&s)
        .contains("\nLake: put back from the copy on lake-2, kept apart before the update."));
}
