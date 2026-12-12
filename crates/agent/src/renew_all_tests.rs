use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use super::*;

fn line(name: &str, role: &str, serial: &str, renewal: &str) -> Line {
    Line {
        name: name.into(),
        role: role.into(),
        serial: Some(serial.into()),
        next_serial: None,
        renewal: renewal.into(),
        requested_at: None,
        grace_until: None,
    }
}

/// The core: `looks` answered in turn (the last one again), `asked` once.
struct Core {
    route: bool,
    looks: RefCell<VecDeque<Vec<Line>>>,
    asked: Vec<Line>,
    asks: Cell<u32>,
}

impl Machines for Core {
    fn look(&self) -> Result<Option<Vec<Line>>, String> {
        if !self.route {
            return Ok(None);
        }
        let mut looks = self.looks.borrow_mut();
        let next = if looks.len() > 1 {
            looks.pop_front().unwrap()
        } else {
            looks[0].clone()
        };
        Ok(Some(next))
    }
    fn ask(&self) -> Result<Vec<Line>, String> {
        self.asks.set(self.asks.get() + 1);
        Ok(self.asked.clone())
    }
}

/// The agent's certificate: renewed here unless `service`, which renews it
/// after `after` looks.
struct Own {
    serial: RefCell<String>,
    service: bool,
    after: Cell<u32>,
}

impl OwnCertificate for Own {
    fn serial(&self) -> Result<String, String> {
        if self.service {
            let left = self.after.get();
            if left == 0 {
                *self.serial.borrow_mut() = "a2".into();
            } else {
                self.after.set(left - 1);
            }
        }
        Ok(self.serial.borrow().clone())
    }
    fn renew(&self) -> Result<bool, String> {
        if self.service {
            return Ok(false);
        }
        *self.serial.borrow_mut() = "a2".into();
        Ok(true)
    }
}

fn own(service: bool) -> Own {
    Own {
        serial: RefCell::new("a1".into()),
        service,
        after: Cell::new(3),
    }
}

fn run_it(core: &Core, own: &Own, wait: Duration) -> (Ended, Vec<String>, Duration) {
    let mut said = Vec::new();
    let mut slept = Duration::ZERO;
    let ended = run(core, own, wait, &mut |d| slept += d, &mut |l| said.push(l)).unwrap();
    (ended, said, slept)
}

#[test]
fn every_machine_asked_is_waited_for_and_one_in_its_grace_is_left() {
    let mut grace = line("trino-worker", "trino-worker", "t1", "grace");
    grace.grace_until = Some("2026-12-11T10:10:00Z".into());
    let before = vec![
        line("updater", "updater", "a1", "agent"),
        line("qd-master", "app", "m1", "none"),
        line("lake-1", "lake", "l1", "none"),
        grace.clone(),
    ];
    let asked = vec![
        line("updater", "updater", "a1", "agent"),
        line("qd-master", "app", "m1", "asked"),
        line("lake-1", "lake", "l1", "asked"),
        grace.clone(),
    ];
    let mut master_done = asked.clone();
    master_done[1] = line("qd-master", "app", "m2", "none");
    let mut all_done = master_done.clone();
    all_done[2] = line("lake-1", "lake", "l2", "none");
    let core = Core {
        route: true,
        looks: RefCell::new(VecDeque::from([
            before,
            asked.clone(),
            master_done,
            all_done,
        ])),
        asked,
        asks: Cell::new(0),
    };
    let (ended, said, slept) = run_it(&core, &own(false), DEFAULT_TIMEOUT);
    assert_eq!(ended, Ended::Done, "{said:#?}");
    assert_eq!(core.asks.get(), 1);
    assert!(
        said[0].contains("agent") && said[0].contains("a1 → a2"),
        "{said:#?}"
    );
    assert!(said
        .iter()
        .any(|l| l.starts_with("trino-worker") && l.contains("kept")));
    assert!(said
        .iter()
        .any(|l| l.starts_with("qd-master") && l.contains("m1 → m2")));
    assert!(said
        .iter()
        .any(|l| l.starts_with("lake-1") && l.contains("l1 → l2")));
    assert_eq!(slept, POLL * 3, "a look every POLL until both are in use");
}

#[test]
fn an_offline_machine_is_not_asked_and_one_not_renewed_in_time_is_named() {
    let before = vec![
        line("updater", "updater", "a1", "agent"),
        line("lake-1", "lake", "l1", "none"),
        line("lake-2", "lake", "k1", "offline"),
    ];
    let asked = vec![
        line("updater", "updater", "a1", "agent"),
        line("lake-1", "lake", "l1", "asked"),
        line("lake-2", "lake", "k1", "offline"),
    ];
    let core = Core {
        route: true,
        looks: RefCell::new(VecDeque::from([before, asked.clone()])),
        asked,
        asks: Cell::new(0),
    };
    let wait = Duration::from_secs(60);
    let (ended, said, slept) = run_it(&core, &own(false), wait);
    assert_eq!(ended, Ended::Partly);
    assert!(said
        .iter()
        .any(|l| l.starts_with("lake-2") && l.contains("offline")));
    assert!(
        said.iter()
            .any(|l| l.starts_with("lake-1") && l.contains("not renewed within 1 min")),
        "{said:#?}"
    );
    assert_eq!(slept, wait, "never past the timeout");
}

#[test]
fn the_agent_in_its_grace_is_kept_and_a_running_service_renews_it() {
    let mut agent = line("updater", "updater", "a1", "agent");
    agent.grace_until = Some("2026-12-11T10:10:00Z".into());
    let core = Core {
        route: true,
        looks: RefCell::new(VecDeque::from([vec![agent.clone()]])),
        asked: vec![agent],
        asks: Cell::new(0),
    };
    let (ended, said, _) = run_it(&core, &own(false), DEFAULT_TIMEOUT);
    assert_eq!(ended, Ended::Done);
    assert!(said[0].contains("kept"), "{said:#?}");

    let plain = line("updater", "updater", "a1", "agent");
    let core = Core {
        route: true,
        looks: RefCell::new(VecDeque::from([vec![plain.clone()]])),
        asked: vec![plain],
        asks: Cell::new(0),
    };
    let (ended, said, _) = run_it(&core, &own(true), DEFAULT_TIMEOUT);
    assert_eq!(ended, Ended::Done, "{said:#?}");
    assert!(said[0].contains("running service"));
    assert!(said.iter().any(|l| l.contains("a1 → a2")), "{said:#?}");
}

#[test]
fn a_core_without_the_route_renews_the_agent_only() {
    let core = Core {
        route: false,
        looks: RefCell::new(VecDeque::new()),
        asked: Vec::new(),
        asks: Cell::new(0),
    };
    let (ended, said, _) = run_it(&core, &own(false), DEFAULT_TIMEOUT);
    assert_eq!(ended, Ended::Done);
    assert_eq!(core.asks.get(), 0);
    assert!(
        said[0].contains("only the agent's certificate"),
        "{said:#?}"
    );
}

#[test]
fn the_timeout_is_minutes_and_at_most_twenty() {
    assert_eq!(timeout(None).unwrap(), DEFAULT_TIMEOUT);
    assert_eq!(timeout(Some("5")).unwrap(), Duration::from_secs(300));
    assert_eq!(timeout(Some("90")).unwrap(), MOST_TIMEOUT);
    assert!(timeout(Some("0")).is_err());
    assert!(timeout(Some("x")).is_err());
}
