//! The joined machines following a version (gap 5 of the update tests):
//! not Updated until every required machine runs it healthy; one that
//! fails, is offline after the grace, or does not follow in the policy's
//! time sends it back, and going back waits for them to follow back.

use super::*;

fn machine(name: &str, state: MachineState, required: bool) -> Machine {
    Machine {
        name: name.into(),
        role: "lake".into(),
        required,
        state,
        logs: None,
    }
}

fn answers(f: &Fake, answers: Vec<Result<Option<Vec<Machine>>, String>>) {
    *f.machines.borrow_mut() = answers.into();
}

#[test]
fn it_is_updated_once_every_machine_runs_it() {
    let f = Fake::new();
    let one = |s| Ok(Some(vec![machine("lake-1", s, true)]));
    answers(
        &f,
        vec![
            one(MachineState::Offline),
            Err("the core restarts".into()),
            one(MachineState::Updating),
            one(MachineState::Current),
        ],
    );
    let mut s = State::new("1.2.0");
    let before = f.now.get();
    run(&f, &mut s, Who::Person);
    assert_eq!(s.installed_version, "1.3.0");
    assert_eq!(s.last.as_ref().unwrap().kind, OutcomeKind::Updated);
    assert_eq!(f.now.get() - before, 30, "three polls of 10 s");
    in_order(&f, &["healthy:1.3.0", "machines:1.3.0", "machines:1.3.0"]);
    assert!(
        f.saved.borrow().iter().any(|s| s.progress.as_deref()
            == Some("waiting for the joined machines: lake-1 (lake): no report yet")),
        "the progress names the machine"
    );
}

#[test]
fn a_machine_that_fails_sends_it_back_and_going_back_waits_for_it() {
    let f = Fake::new();
    let one = |s| Ok(Some(vec![machine("lake-1", s, true)]));
    answers(
        &f,
        vec![
            one(MachineState::Failed(
                "lake-rustfs: gate is unhealthy".into(),
            )),
            one(MachineState::Updating),
            one(MachineState::Current),
        ],
    );
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::RolledBack, "{}", last.detail);
    assert!(
        last.detail.contains(
            "machine lake-1 (lake) does not run it healthy: lake-rustfs: gate is unhealthy"
        ),
        "{}",
        last.detail
    );
    assert!(
        last.detail.ends_with("nothing was lost."),
        "{}",
        last.detail
    );
    assert_eq!(s.installed_version, "1.2.0");
    in_order(
        &f,
        &[
            "machines:1.3.0",
            "start:1.2.0",
            "machines:1.2.0",
            "machines:1.2.0",
        ],
    );
}

#[test]
fn an_offline_machine_fails_after_the_grace_and_an_older_qd_node_is_only_told() {
    let f = Fake::new();
    answers(
        &f,
        vec![Ok(Some(vec![
            machine("lake-1", MachineState::Offline, true),
            machine("worker-1", MachineState::Legacy, true),
        ]))],
    );
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::RolledBack);
    assert!(
        last.detail
            .contains("lake-1 (lake) has not called the core in 3 minutes"),
        "{}",
        last.detail
    );

    let f = Fake::new();
    answers(
        &f,
        vec![Ok(Some(vec![
            machine("worker-1", MachineState::Legacy, true),
            machine("old-lake", MachineState::Offline, false),
        ]))],
    );
    let mut s = State::new("1.2.0");
    let before = f.now.get();
    run(&f, &mut s, Who::Person);
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::Updated, "{}", last.detail);
    assert!(
        last.detail
            .contains("worker-1 (lake) runs a qd-node that does not report"),
        "{}",
        last.detail
    );
    assert!(
        last.detail
            .contains("old-lake (lake), draining, is offline"),
        "{}",
        last.detail
    );
    let waited = f.now.get() - before;
    assert!((180..200).contains(&waited), "the grace only: {waited}");
}

#[test]
fn a_machine_that_does_not_follow_in_time_sends_it_back() {
    let f = Fake::new();
    f.orders.borrow_mut().policy.machines_timeout_secs = 120;
    answers(
        &f,
        vec![Ok(Some(vec![machine(
            "lake-1",
            MachineState::Updating,
            true,
        )]))],
    );
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::RolledBack);
    assert!(
        last.detail
            .contains("not every joined machine runs it within 2 min: lake-1 (lake)"),
        "{}",
        last.detail
    );
    assert!(
        last.detail
            .contains("the joined machines did not all follow back"),
        "going back waited too: {}",
        last.detail
    );
}

#[test]
fn a_core_that_does_not_say_is_not_waited_for() {
    let f = Fake::new();
    let mut s = State::new("1.2.0");
    let before = f.now.get();
    run(&f, &mut s, Who::Person);
    assert_eq!(s.last.as_ref().unwrap().kind, OutcomeKind::Updated);
    assert_eq!(
        s.last.as_ref().unwrap().detail,
        "updated from 1.2.0 to 1.3.0"
    );
    assert!(f.did("machines:1.3.0"));
    assert_eq!(f.now.get() - before, 0);
}

#[test]
fn a_role_the_core_was_not_told_sends_it_back_though_the_machines_report_current() {
    // 2026-12-24: lake-rustfs's package lacked a folder its compose.yml
    // mounts; its role was not told, lake-1 got nothing of it and reported
    // current. The version must not be Updated so.
    let f = Fake::new();
    *f.untold.borrow_mut() =
        vec!["lake-rustfs's role lake: compose.yml mounts ./lake, which the package lacks".into()];
    answers(
        &f,
        vec![Ok(Some(vec![machine(
            "lake-1",
            MachineState::Current,
            true,
        )]))],
    );
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::RolledBack, "{}", last.detail);
    assert!(
        last.detail.contains(
            "the core was not told lake-rustfs's role lake: compose.yml mounts ./lake, \
             which the package lacks"
        ),
        "{}",
        last.detail
    );
    assert_eq!(s.installed_version, "1.2.0");
}
