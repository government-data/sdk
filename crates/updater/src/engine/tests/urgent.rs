//! Urgent versions and the installed version's support (decision 0029).

use super::*;
use crate::state::{Support, SupportStatus};

fn urgent_offer(version: &str) -> Offer {
    let mut o = offer(version);
    o.urgent = true;
    o
}

fn withdrawn() -> Support {
    Support {
        status: SupportStatus::Withdrawn,
        until: None,
        reason: "loses rows".into(),
        update_to: Some("1.3.0".into()),
    }
}

#[test]
fn an_urgent_version_does_not_wait_for_the_window_in_automatic_mode() {
    let f = Fake::new();
    *f.orders.borrow_mut() = automatic();
    *f.cloud.borrow_mut() = Some(Ok(urgent_offer("1.3.0")));
    f.scheduled.set(1);
    f.at_hour(14);
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Service);
    assert_eq!(s.installed_version, "1.3.0");
}

#[test]
fn an_urgent_version_still_waits_for_approval_a_pause_or_a_failure() {
    // With approval: prepared and announced, not started.
    let f = Fake::new();
    *f.cloud.borrow_mut() = Some(Ok(urgent_offer("1.3.0")));
    f.at_hour(14);
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Service);
    assert!(matches!(s.phase, Phase::Prepared { .. }));
    assert!(s.available.as_ref().unwrap().urgent);
    assert!(!f.did("maintenance:on"));

    // Paused by an administrator.
    let f = Fake::new();
    *f.orders.borrow_mut() = automatic();
    f.orders.borrow_mut().policy.paused = true;
    *f.cloud.borrow_mut() = Some(Ok(urgent_offer("1.3.0")));
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Service);
    assert!(matches!(s.phase, Phase::Prepared { .. }));

    // A version that failed here once.
    let f = Fake::new();
    *f.orders.borrow_mut() = automatic();
    *f.cloud.borrow_mut() = Some(Ok(urgent_offer("1.3.0")));
    let mut s = State::new("1.2.0");
    s.failed.push("1.3.0".into());
    run(&f, &mut s, Who::Service);
    assert!(matches!(s.phase, Phase::Prepared { .. }));
}

#[test]
fn the_installed_versions_support_is_kept_and_reported() {
    let f = Fake::new();
    let mut o = urgent_offer("1.3.0");
    o.support = Some(withdrawn());
    *f.cloud.borrow_mut() = Some(Ok(o));
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Service);
    assert_eq!(s.support, Some(withdrawn()));
    let json = serde_json::to_value(f.saved.borrow().last().unwrap()).unwrap();
    assert_eq!(json["support"]["status"], "withdrawn");
    assert_eq!(json["support"]["update_to"], "1.3.0");
    assert_eq!(json["available"]["urgent"], true);

    // Nothing newer: still said; the cloud unreachable: the last word kept.
    let mut up_to_date = offer("1.2.0");
    up_to_date.support = Some(Support {
        update_to: None,
        ..withdrawn()
    });
    *f.cloud.borrow_mut() = Some(Ok(up_to_date));
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    assert_eq!(s.support.as_ref().unwrap().status, SupportStatus::Withdrawn);
    *f.cloud.borrow_mut() = Some(Err(CloudError::Network("down".into())));
    run(&f, &mut s, Who::Person);
    assert_eq!(s.support.as_ref().unwrap().status, SupportStatus::Withdrawn);
}

#[test]
fn an_update_forgets_the_previous_versions_support_and_asks_again() {
    let f = Fake::new();
    *f.orders.borrow_mut() = automatic();
    let mut o = urgent_offer("1.3.0");
    o.support = Some(withdrawn());
    *f.cloud.borrow_mut() = Some(Ok(o));
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Service);
    assert_eq!(s.installed_version, "1.3.0");
    assert_eq!(s.support, None, "1.2.0's withdrawal is not 1.3.0's");
    assert_eq!(s.last_check, None, "the next round asks the cloud");

    let mut now = offer("1.3.0");
    now.support = Some(Support {
        status: SupportStatus::Supported,
        until: None,
        reason: String::new(),
        update_to: None,
    });
    *f.cloud.borrow_mut() = Some(Ok(now));
    run(&f, &mut s, Who::Service);
    assert_eq!(s.support.as_ref().unwrap().status, SupportStatus::Supported);
}

#[test]
fn support_reads_as_one_line() {
    let w = withdrawn();
    assert_eq!(
        w.describe("1.2.0"),
        "1.2.0 was withdrawn by its publisher: loses rows; update to 1.3.0 (qd update)"
    );
    let u = Support {
        status: SupportStatus::Unsupported,
        until: Some("2026-12-31".into()),
        reason: String::new(),
        update_to: None,
    };
    assert_eq!(
        u.describe("1.2.0"),
        "1.2.0 is no longer supported (its support ended 2026-12-31); \
         no supported version is offered to it yet"
    );
    let ok = Support {
        status: SupportStatus::Supported,
        until: Some("2027-06-30".into()),
        reason: String::new(),
        update_to: None,
    };
    assert!(!ok.warns());
    assert_eq!(ok.describe("1.2.0"), "1.2.0 is supported until 2027-06-30");
}

#[test]
fn an_older_state_file_reads_without_support() {
    let json = serde_json::json!({
        "phase": "idle", "installed_version": "1.2.0",
        "available": { "version": "1.3.0", "notes": "" }
    });
    let s: State = serde_json::from_value(json).unwrap();
    assert_eq!(s.support, None);
    assert!(!s.available.unwrap().urgent);
}
