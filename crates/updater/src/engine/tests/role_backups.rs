//! A role's critical volume dumped on its own machines (decision 0020):
//! the backup waits for the core to say every machine checked its dump,
//! asking under the master's backup id; a failure or the policy's time
//! running out fails the backup before anything is touched.

use super::*;

fn answers(f: &Fake, answers: Vec<Result<RoleBackup, String>>) {
    *f.role_backups.borrow_mut() = answers.into();
}

/// Not updated: prepared still, out of maintenance, the backup's failure
/// as the outcome.
fn not_updated(f: &Fake, s: &State, why: &str) {
    assert!(matches!(s.phase, Phase::Prepared { .. }), "{:?}", s.phase);
    assert_eq!(s.installed_version, "1.2.0");
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::Failed);
    assert!(last.detail.contains(why), "{}", last.detail);
    assert!(!f.did("put_version:1.3.0"));
    assert!(!f.maintenance.get(), "it is not left in maintenance");
}

#[test]
fn with_no_role_volume_it_updates_as_before() {
    let f = Fake::new();
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    assert_eq!(s.installed_version, "1.3.0");
    in_order(
        &f,
        &[
            "back_up",
            "role_backup:government-data-1",
            "save_package:core:1.2.0",
        ],
    );
}

#[test]
fn it_waits_for_every_machine_then_applies_asking_under_the_same_id() {
    let f = Fake::new();
    answers(
        &f,
        vec![
            Ok(RoleBackup::Pending),
            Err("the core did not answer".into()),
            Ok(RoleBackup::Pending),
            Ok(RoleBackup::Checked),
        ],
    );
    let mut s = State::new("1.2.0");
    let before = f.now.get();
    run(&f, &mut s, Who::Person);
    assert_eq!(s.installed_version, "1.3.0");
    let asked = f
        .calls
        .borrow()
        .iter()
        .filter(|c| *c == "role_backup:government-data-1")
        .count();
    assert_eq!(asked, 4, "the same id each time");
    let waited = f.now.get() - before;
    assert!(waited >= 3 * 30, "it polled every 30 s: {waited}");
    in_order(
        &f,
        &["back_up", "role_backup:government-data-1", "start:1.3.0"],
    );
}

#[test]
fn a_machine_that_fails_its_dump_fails_the_backup() {
    let f = Fake::new();
    answers(
        &f,
        vec![
            Ok(RoleBackup::Pending),
            Ok(RoleBackup::Failed("lake-1: not enough free space".into())),
        ],
    );
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    not_updated(&f, &s, "lake-1: not enough free space");
    assert!(!f.did("save_package:core:1.2.0"));
}

#[test]
fn no_check_within_the_policy_s_time_fails_the_backup() {
    let f = Fake::new();
    let pending = (0..1000).map(|_| Ok(RoleBackup::Pending)).collect();
    answers(&f, pending);
    f.orders.borrow_mut().policy.role_backup_timeout_secs = 600;
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    not_updated(&f, &s, "no role backup checked within 10 min");
    let left = f.role_backups.borrow().len();
    assert!(left > 900, "it stopped asking at the timeout: {left} left");
}

#[test]
fn the_default_time_is_two_hours() {
    assert_eq!(Policy::default().role_backup_timeout_secs, 7200);
    let policy: Policy = serde_json::from_str(r#"{"mode":"manual"}"#).unwrap();
    assert_eq!(
        policy.role_backup_timeout_secs, 7200,
        "a core that does not say"
    );
}

#[test]
fn no_room_for_a_role_backup_refuses_before_anything_stops() {
    let f = Fake::new().failing("room");
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    not_updated(
        &f,
        &s,
        "not updated: no room for a role backup: lake-1, which holds the lake, has 12 bytes free",
    );
    assert!(f.did("role_backup_room"));
    assert!(!f.did("maintenance:on"), "never in maintenance");
    assert!(!f.did("back_up"));
    // Room made: the next start updates.
    f.fails.borrow_mut().remove("room");
    run(&f, &mut s, Who::Person);
    assert_eq!(s.installed_version, "1.3.0");
    in_order(&f, &["role_backup_room", "maintenance:on", "back_up"]);
}
