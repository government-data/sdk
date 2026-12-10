//! The release's agent (gap 6 of the update tests): downloaded with the
//! version, taken when the moment comes, before anything is touched.

use super::*;
use crate::policy::Request;

fn with_agent(version: &str) -> Offer {
    let mut o = offer(version);
    o.agent = Some(OfferedAgent {
        version: "0.26.0".into(),
        key: "agents/x86_64/abc".into(),
        sha256: "abc".into(),
    });
    o
}

#[test]
fn the_agent_is_prepared_with_the_version_and_taken_before_the_update() {
    let f = Fake::new();
    *f.cloud.borrow_mut() = Some(Ok(with_agent("1.3.0")));
    f.agent_steps.borrow_mut().push_back(AgentStep::Restart);
    f.orders.borrow_mut().request = Some(Request { id: "r1".into() });
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Service);

    // Downloaded with the packages; the agent restarts before maintenance.
    in_order(
        &f,
        &[
            "pull_images:1.3.0",
            "download_agent:0.26.0",
            "agent_step:0.26.0",
        ],
    );
    let Phase::Prepared { target } = &s.phase else {
        panic!("{:?}", s.phase)
    };
    assert_eq!(
        target.agent.as_ref().unwrap().path,
        PathBuf::from("/agents/abc")
    );
    assert!(!f.did("maintenance:on"), "nothing touched");
    assert_eq!(s.handled_request, None, "the new agent takes the request");
    assert!(s.progress.as_deref().unwrap().contains("restarts"));

    // The new binary: it runs that agent already, and goes on.
    f.calls.borrow_mut().clear();
    run(&f, &mut s, Who::Service);
    in_order(&f, &["agent_step:0.26.0", "maintenance:on"]);
    assert_eq!(s.installed_version, "1.3.0");
    assert_eq!(s.handled_request.as_deref(), Some("r1"));
}

#[test]
fn an_agent_that_did_not_take_over_fails_the_update_untouched() {
    let f = Fake::new();
    *f.cloud.borrow_mut() = Some(Ok(with_agent("1.3.0")));
    f.agent_steps
        .borrow_mut()
        .push_back(AgentStep::Refused("it exited at start (status 1)".into()));
    f.orders.borrow_mut().request = Some(Request { id: "r1".into() });
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Service);

    assert_eq!(s.phase, Phase::Idle);
    assert_eq!(s.installed_version, "1.2.0");
    assert!(!f.did("maintenance:on"));
    assert_eq!(s.failed, ["1.3.0"]);
    assert_eq!(s.handled_request.as_deref(), Some("r1"));
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::Failed);
    assert!(
        last.detail
            .contains("0.26.0 did not take over: it exited at start"),
        "{}",
        last.detail
    );
}

#[test]
fn an_agent_that_does_not_download_fails_the_preparation() {
    let f = Fake::new().failing("agent");
    *f.cloud.borrow_mut() = Some(Ok(with_agent("1.3.0")));
    let mut s = State::new("1.2.0");
    run(&f, &mut s, Who::Person);
    assert_eq!(s.phase, Phase::Idle);
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::Failed);
    assert!(last.detail.contains("could not prepare"), "{}", last.detail);
}
