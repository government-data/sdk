//! `qd config approve|resolve|discard` against a fake catalog module.

use std::cell::RefCell;

use serde_json::{json, Value};

use super::*;
use crate::api::configuration::{Conflict, Listed, Overview};

#[derive(Default)]
struct Fake {
    releases: RefCell<Vec<Listed>>,
    /// The answers, in order; each call takes the first.
    answers: RefCell<Vec<(u16, Value)>>,
    sent: RefCell<Vec<(String, String, Value)>>,
    waiting: bool,
}

impl Decisions for Fake {
    fn overview(&self) -> Result<Overview, String> {
        Ok(Overview {
            releases: self.releases.borrow().clone(),
            compatibility: None,
        })
    }
    fn send(&self, method: &str, rest: &str, body: &Value) -> Result<(u16, Value), String> {
        self.sent
            .borrow_mut()
            .push((method.into(), rest.into(), body.clone()));
        Ok(self.answers.borrow_mut().remove(0))
    }
    fn waiting(&self, _: &str) -> Result<bool, String> {
        Ok(self.waiting)
    }
}

fn release(version: &str, state: &str, conflicts: &[(&str, &str)]) -> Listed {
    Listed {
        version: version.into(),
        sha256: "ab".repeat(32),
        state: state.into(),
        datasets: vec!["loans".into(), "people".into()],
        main_commit: None,
        reason: None,
        dashboards_requested_at: None,
        conflicts: conflicts
            .iter()
            .map(|(d, f)| Conflict {
                exported: false,
                dataset: d.to_string(),
                file: f.to_string(),
            })
            .collect(),
    }
}

fn words(w: &[&str]) -> Vec<String> {
    w.iter().map(|s| s.to_string()).collect()
}

#[test]
fn the_options_are_read() {
    assert_eq!(
        parse("approve", &words(&["0.1.3", "--yes"])).unwrap(),
        Decision::Approve {
            version: "0.1.3".into(),
            yes: true
        }
    );
    assert_eq!(
        parse(
            "resolve",
            &words(&["0.1.3", "loans/Id.yaml", "--keep", "local"])
        )
        .unwrap(),
        Decision::Resolve {
            version: "0.1.3".into(),
            dataset: "loans".into(),
            file: "Id.yaml".into(),
            keep: Keep::Local
        }
    );
    assert!(parse("resolve", &words(&["0.1.3", "loans/Id.yaml"]))
        .unwrap_err()
        .contains("--keep"));
    assert!(
        parse("resolve", &words(&["0.1.3", "loans", "--keep", "release"]))
            .unwrap_err()
            .contains("DATASET/FILE")
    );
    assert!(
        parse("resolve", &words(&["0.1.3", "a/b", "--keep", "edit"]))
            .unwrap_err()
            .contains("release or local")
    );
    assert!(parse("approve", &words(&[])).is_err());
    assert!(parse("approve", &words(&["0.1.3", "--force"]))
        .unwrap_err()
        .contains("--force"));
    assert!(parse("resolve", &words(&["0.1.3", "a/b", "--yes"])).is_err());
}

#[test]
fn approve_shows_the_release_asks_and_approves() {
    let host = Fake {
        waiting: true,
        ..Fake::default()
    };
    *host.releases.borrow_mut() = vec![release("0.1.3", "pending_approval", &[])];
    host.answers
        .borrow_mut()
        .push((200, json!({ "commit": "c0ffee" })));
    let d = parse("approve", &words(&["0.1.3"])).unwrap();

    // Not confirmed: nothing sent.
    let mut asked = String::new();
    let err = run(&host, &d, "alice", &mut |q| {
        asked = q.into();
        false
    })
    .unwrap_err();
    assert_eq!(err, "release 0.1.3 not approved");
    assert!(asked.contains("datasets    2 (loans, people)"), "{asked}");
    assert!(asked.contains("conflicts   0"), "{asked}");
    assert!(host.sent.borrow().is_empty());

    let lines = run(&host, &d, "alice", &mut |_| true).unwrap();
    assert_eq!(lines[0], "approved    0.1.3 main c0ffee");
    assert!(lines[1].starts_with("next        the agent imports"));
    let sent = host.sent.borrow();
    assert_eq!(
        sent[0],
        (
            "POST".into(),
            "/0.1.3/approve".into(),
            json!({ "operator": "alice" })
        )
    );
}

#[test]
fn approve_with_a_conflict_says_how_to_choose_it() {
    let host = Fake::default();
    *host.releases.borrow_mut() = vec![release(
        "0.1.3",
        "pending_approval",
        &[("loans", "Id.yaml"), ("people", "mapping")],
    )];
    let d = parse("approve", &words(&["0.1.3", "--yes"])).unwrap();
    let err = run(&host, &d, "alice", &mut |_| true).unwrap_err();
    assert!(
        err.starts_with("release 0.1.3 has 2 open conflict(s)"),
        "{err}"
    );
    assert!(err.contains("sudo qd config resolve 0.1.3 loans/Id.yaml --keep release|local"));
    assert!(err.contains("people/mapping"));
    assert!(host.sent.borrow().is_empty());
}

#[test]
fn a_release_not_pending_or_unknown_is_not_sent() {
    let host = Fake::default();
    *host.releases.borrow_mut() = vec![release("0.1.2", "applied", &[])];
    let approve = |v: &str| parse("approve", &words(&[v, "--yes"])).unwrap();
    let err = run(&host, &approve("0.1.2"), "a", &mut |_| true).unwrap_err();
    assert_eq!(
        err,
        "release 0.1.2 is applied: only a release pending approval is decided"
    );
    let err = run(&host, &approve("9.9.9"), "a", &mut |_| true).unwrap_err();
    assert!(err.contains("not in the catalog"), "{err}");
    let discard = parse("discard", &words(&["0.1.2", "--yes"])).unwrap();
    assert!(run(&host, &discard, "a", &mut |_| true).is_err());
    assert!(host.sent.borrow().is_empty());
}

#[test]
fn the_catalog_s_refusals_are_said() {
    let host = Fake::default();
    *host.releases.borrow_mut() = vec![release("0.1.3", "pending_approval", &[])];
    let d = parse("approve", &words(&["0.1.3", "--yes"])).unwrap();
    for (answer, says) in [
        (
            (409, json!({ "error": "stale" })),
            "main changed while release 0.1.3 was approved",
        ),
        ((409, json!({ "error": "not_pending" })), "no longer waits"),
        (
            (
                422,
                json!({ "error": "uncompiled", "detail": "uncompiled: loans/Id.yaml: x" }),
            ),
            "does not compile against main now: uncompiled: loans/Id.yaml: x",
        ),
        (
            (503, json!({ "error": "catalog_unavailable" })),
            "nothing was changed: try again",
        ),
        ((404, Value::Null), "predates `qd config approve"),
        (
            (
                403,
                json!({ "error": "the update agent's certificate only" }),
            ),
            "refused the agent's certificate",
        ),
        ((500, json!({ "error": "boom" })), "answered 500 boom"),
    ] {
        host.answers.borrow_mut().push(answer);
        let err = run(&host, &d, "a", &mut |_| true).unwrap_err();
        assert!(err.contains(says), "{err}");
    }
}

#[test]
fn resolve_and_discard_send_the_choice_and_the_operator() {
    let host = Fake::default();
    *host.releases.borrow_mut() = vec![release(
        "0.1.3",
        "pending_approval",
        &[("loans", "Id.yaml")],
    )];
    host.answers
        .borrow_mut()
        .push((200, json!({ "conflicts": [] })));
    let d = parse(
        "resolve",
        &words(&["0.1.3", "loans/Id.yaml", "--keep", "release"]),
    )
    .unwrap();
    let lines = run(&host, &d, "alice", &mut |_| unreachable!()).unwrap();
    assert_eq!(
        lines,
        [
            "resolved    0.1.3 loans/Id.yaml: kept the release's file; 0 conflict(s) open",
            "next        sudo qd config approve 0.1.3"
        ]
    );
    host.answers
        .borrow_mut()
        .push((409, json!({ "error": "no_conflict" })));
    let err = run(&host, &d, "alice", &mut |_| true).unwrap_err();
    assert!(err.contains("not an open conflict"), "{err}");

    host.answers.borrow_mut().push((204, Value::Null));
    let d = parse("discard", &words(&["0.1.3"])).unwrap();
    assert_eq!(
        run(&host, &d, "alice", &mut |_| false).unwrap_err(),
        "release 0.1.3 not discarded"
    );
    let lines = run(&host, &d, "alice", &mut |_| true).unwrap();
    assert_eq!(lines, ["discarded   0.1.3"]);
    let sent = host.sent.borrow();
    assert_eq!(
        sent[0],
        (
            "PUT".into(),
            "/0.1.3/conflicts/loans/Id.yaml".into(),
            json!({ "operator": "alice", "choice": "release" })
        )
    );
    assert_eq!(sent.last().unwrap().0, "DELETE");
    assert_eq!(sent.last().unwrap().1, "/0.1.3");
}

#[test]
fn status_lists_the_pending_releases_and_their_conflicts() {
    let o = Overview {
        releases: vec![
            release("0.1.4", "pending_approval", &[("loans", "Id.yaml")]),
            release("0.1.3", "pending_approval", &[]),
            release("0.1.2", "applied", &[]),
        ],
        compatibility: None,
    };
    assert_eq!(
        pending_lines(&o),
        [
            "pending     0.1.4 (2 dataset(s), 1 conflict(s))",
            "conflict    0.1.4 loans/Id.yaml (sudo qd config resolve 0.1.4 loans/Id.yaml --keep release|local)",
            "pending     0.1.3 (2 dataset(s), 0 conflict(s))",
            "approve     sudo qd config approve 0.1.3",
        ]
    );
}

#[test]
fn an_exported_edit_is_listed_but_does_not_hold_the_approval() {
    let mut r = release("0.1.5", "pending_approval", &[]);
    r.conflicts.push(Conflict {
        dataset: "loans".into(),
        file: "Id.yaml".into(),
        exported: true,
    });
    let o = Overview {
        releases: vec![r],
        compatibility: None,
    };
    let lines = pending_lines(&o);
    assert_eq!(lines[0], "pending     0.1.5 (2 dataset(s), 0 conflict(s))");
    assert!(
        lines[1].starts_with("exported    0.1.5 loans/Id.yaml: exported from here"),
        "{}",
        lines[1]
    );
    assert_eq!(lines[2], "approve     sudo qd config approve 0.1.5");
}

#[test]
fn path_segments_are_encoded() {
    assert_eq!(enc("0.1.3+b1"), "0.1.3+b1");
    assert_eq!(enc("a b/c"), "a%20b%2Fc");
}
