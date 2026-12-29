use std::path::{Path, PathBuf};

use super::*;

fn home(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("agent-self-update-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn script(path: &Path, body: &str) -> String {
    crate::fake_exec::write(path, &format!("#!/bin/sh\n{body}\n"));
    sha256_of(path).unwrap()
}

/// An agent running from `home`'s binary, and a release agent beside.
fn setup(name: &str, new_body: &str) -> (PathBuf, SelfUpdate, TargetAgent) {
    let d = home(name);
    let exe = d.join(BINARY);
    let old = script(&exe, "echo government-data-agent 0.1.0");
    let downloaded = d.join("downloaded");
    let sha256 = script(&downloaded, new_body);
    let me = SelfUpdate::new(&d, exe, old).at_version(semver::Version::new(0, 25, 0));
    let a = TargetAgent {
        version: "0.25.0".into(),
        sha256,
        path: downloaded,
    };
    (d, me, a)
}

#[test]
fn the_same_agent_is_kept() {
    let (d, me, mut a) = setup("same", "exit 0");
    a.sha256 = me.sha256().to_string();
    assert_eq!(me.step(&a), AgentStep::Current);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_release_agent_is_checked_then_put_with_the_previous_kept() {
    let (d, me, a) = setup("put", "echo government-data-agent 0.25.0+t1");
    let before = std::fs::read(d.join(BINARY)).unwrap();
    assert_eq!(me.step(&a), AgentStep::Restart);
    assert_eq!(sha256_of(&d.join(BINARY)).unwrap(), a.sha256);
    assert_eq!(
        std::fs::read(d.join("government-data-agent.prev")).unwrap(),
        before
    );
    let p = Record::read(&d.join("pending")).unwrap();
    assert_eq!(p.get("to_sha256"), Some(a.sha256.as_str()));
    assert_eq!(p.get("from_sha256"), Some(me.sha256()));
    assert_eq!(p.get("starts"), Some("0"));
    assert!(!d.join("government-data-agent.new").exists());

    // The new binary's start: on trial until ready.
    let new = SelfUpdate::new(&d, d.join(BINARY), a.sha256.clone());
    assert!(new.starting());
    new.ready(true);
    assert!(!d.join("pending").exists());
    let r = Record::read(&d.join("replaced")).unwrap();
    assert_eq!(r.get("to_sha256"), Some(a.sha256.as_str()));
    assert!(!new.starting(), "no trial any more");
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_binary_that_does_not_answer_its_version_is_refused_and_not_put() {
    let (d, me, a) = setup("broken", "echo nope >&2; exit 3");
    let before = std::fs::read(d.join(BINARY)).unwrap();
    let AgentStep::Refused(why) = me.step(&a) else {
        panic!("not refused")
    };
    assert!(
        why.contains("does not run here") && why.contains("nope"),
        "{why}"
    );
    assert_eq!(std::fs::read(d.join(BINARY)).unwrap(), before);
    assert!(!d.join("pending").exists());
    // Asked again, it is refused from the record, not tried.
    let AgentStep::Refused(again) = me.step(&a) else {
        panic!("not refused")
    };
    assert_eq!(again, why);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_changed_download_is_refused() {
    let (d, me, mut a) = setup("changed", "echo government-data-agent 0.25.0");
    a.sha256 = "0".repeat(64);
    let AgentStep::Refused(why) = me.step(&a) else {
        panic!("not refused")
    };
    assert!(why.contains("the SHA-256 is"), "{why}");
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn an_older_agent_or_one_run_from_elsewhere_keeps_itself() {
    let (d, me, mut a) = setup("older", "echo government-data-agent 0.24.0");
    a.version = "0.24.9".into();
    assert_eq!(me.step(&a), AgentStep::Current);
    a.version = "0.25.0".into();
    let elsewhere = SelfUpdate::new(&d, d.join("bin/government-data-agent"), "x".into())
        .at_version(semver::Version::new(0, 25, 0));
    assert_eq!(elsewhere.step(&a), AgentStep::Current);
    assert!(!d.join("pending").exists());
    std::fs::remove_dir_all(d).unwrap();
}

/// The unit's guard, run as systemd runs it.
fn guard(d: &Path, what: &str, exit: Option<(&str, &str, &str)>) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packaging/systemd/government-data-agent-guard");
    let mut c = std::process::Command::new("sh");
    c.arg(script).arg(what).env("QD_AGENT_HOME", d);
    if let Some((result, code, status)) = exit {
        c.env("SERVICE_RESULT", result)
            .env("EXIT_CODE", code)
            .env("EXIT_STATUS", status);
    }
    let out = c.output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn the_guard_puts_the_previous_agent_back_after_two_failed_starts() {
    let (d, me, a) = setup("guard", "echo government-data-agent 0.25.0");
    let before = std::fs::read(d.join(BINARY)).unwrap();
    assert_eq!(me.step(&a), AgentStep::Restart);
    // The old agent's own stop for the restart is not the new one's.
    guard(&d, "stop", Some(("success", "exited", "75")));
    assert_eq!(
        Record::read(&d.join("pending")).unwrap().get("last_exit"),
        None
    );
    for _ in 0..2 {
        guard(&d, "start", None);
        guard(&d, "stop", Some(("exit-code", "exited", "1")));
    }
    assert_eq!(
        Record::read(&d.join("pending")).unwrap().get("starts"),
        Some("2")
    );
    assert_eq!(sha256_of(&d.join(BINARY)).unwrap(), a.sha256, "two tries");
    guard(&d, "start", None);
    assert_eq!(
        std::fs::read(d.join(BINARY)).unwrap(),
        before,
        "the previous one is back"
    );
    assert!(!d.join("pending").exists());
    let back = Record::read(&d.join("rolled-back.new")).unwrap();
    assert_eq!(back.get("to_sha256"), Some(a.sha256.as_str()));
    let why = reason(&back);
    assert!(why.contains("2 times") && why.contains("exited 1"), "{why}");

    // The previous agent starts: it keeps the record and refuses that agent.
    let old = SelfUpdate::new(&d, d.join(BINARY), me.sha256().to_string())
        .at_version(semver::Version::new(0, 25, 0));
    assert!(!old.starting());
    assert!(d.join("rolled-back").exists() && !d.join("rolled-back.new").exists());
    let AgentStep::Refused(refused) = old.step(&a) else {
        panic!("not refused")
    };
    assert_eq!(refused, why);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_guard_does_nothing_without_a_trial() {
    let d = home("guard-idle");
    guard(&d, "start", None);
    guard(&d, "stop", Some(("exit-code", "exited", "1")));
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_version_names_the_build_when_there_is_one() {
    assert!(version_line().starts_with("government-data-agent "));
    assert!(version().starts_with(env!("CARGO_PKG_VERSION")));
}

#[test]
fn an_agent_whose_version_does_not_parse_is_refused() {
    let (d, me, mut a) = setup("unparsed", "echo government-data-agent 0.26.0");
    for v in ["", "latest", "0.26", "v0.26.0.1"] {
        a.version = v.into();
        assert!(
            matches!(me.step(&a), AgentStep::Refused(_)),
            "{v:?} must not be put"
        );
        assert!(!d.join("pending").exists(), "{v:?} was put");
    }
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn an_older_pre_release_agent_keeps_itself() {
    let (d, me, mut a) = setup("pre", "echo government-data-agent 0.25.0-rc.1");
    a.version = "0.25.0-rc.1".into();
    assert_eq!(me.step(&a), AgentStep::Current);
    assert!(!d.join("pending").exists());
    std::fs::remove_dir_all(d).unwrap();
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]
    /// Whatever the release names, an agent older than this one (by
    /// precedence) is never put in its place.
    #[test]
    fn an_older_agent_is_never_put(
        minor in 0u64..30, patch in 0u64..3, pre in proptest::option::of("[a-z]{1,3}(\\.(0|[1-9][0-9]?))?"),
    ) {
        let mut v = semver::Version::new(0, minor, patch);
        if let Some(p) = &pre {
            v.pre = semver::Prerelease::new(p).unwrap();
        }
        let (d, me, mut a) = setup("prop", &format!("echo government-data-agent {v}"));
        a.version = v.to_string();
        let older = v.cmp_precedence(&semver::Version::new(0, 25, 0)) == std::cmp::Ordering::Less;
        let step = me.step(&a);
        if older {
            proptest::prop_assert_eq!(step, AgentStep::Current);
            proptest::prop_assert!(!d.join("pending").exists());
        } else {
            proptest::prop_assert_eq!(step, AgentStep::Restart);
        }
        std::fs::remove_dir_all(d).unwrap();
    }
}
