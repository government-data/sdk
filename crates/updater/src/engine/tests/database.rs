//! A new PostgreSQL major: upgraded after the packages are put and before
//! anything is provisioned or started; a failure goes back.

use super::*;

#[test]
fn the_database_is_upgraded_after_the_version_is_put_and_before_anything_starts() {
    let f = Fake::new();
    *f.upgraded.borrow_mut() = Some("PostgreSQL 16 → 17".into());
    *f.database_note.borrow_mut() = Some("PostgreSQL 16 → 17 by dump and reload, checked".into());
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    in_order(
        &f,
        &[
            "put_version:1.3.0",
            "upgrade_database:1.3.0:1.2.0->1.3.0",
            "provision:core",
            "start:1.3.0",
        ],
    );
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::Updated);
    assert_eq!(
        last.detail,
        "updated from 1.2.0 to 1.3.0. PostgreSQL 16 → 17 by dump and reload, checked"
    );
}

#[test]
fn a_failed_upgrade_goes_back_with_nothing_provisioned_or_started_on_the_new_version() {
    let f = Fake::new().failing("upgrade_database");
    *f.database_note.borrow_mut() =
        Some("PostgreSQL stayed on its volume of before (16), untouched.".into());
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    assert!(!f.did("provision:core"));
    assert!(!f.did("start:1.3.0"));
    in_order(
        &f,
        &[
            "upgrade_database:1.3.0:1.2.0->1.3.0",
            "put_version:1.2.0",
            "start:1.2.0",
        ],
    );
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::RolledBack);
    assert!(
        last.detail.starts_with(
            "could not apply: the database's upgrade failed: restoring the dump: \
             ERROR: out of shared memory. It went back to 1.2.0. PostgreSQL stayed"
        ),
        "{}",
        last.detail
    );
    assert!(!last.detail.contains("nothing was lost"));
    assert!(
        !f.did("restore:/backups/government-data-1"),
        "no restore needed"
    );
    assert_eq!(s.failed, vec!["1.3.0".to_string()]);
}

#[test]
fn without_an_upgrade_nothing_changes_in_the_outcome() {
    let f = Fake::new();
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    assert_eq!(
        s.last.as_ref().unwrap().detail,
        "updated from 1.2.0 to 1.3.0"
    );
}
