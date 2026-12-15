//! Withdrawn and unsupported versions (decision 0029).

mod common;

use common::{bytes, index, platform};
use index_model::{bucket, is_date, Index, IndexError, Support};
use semver::Version;
use serde_json::{json, Value};

fn parsed(versions: Vec<Value>) -> Index {
    Index::parse(&bytes(&index(1, versions))).unwrap()
}

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

fn withdrawn(mut p: Value, reason: &str) -> Value {
    p["paused"] = json!(true);
    p["withdrawn"] = json!({ "at": "2026-12-09T10:00:00Z", "reason": reason });
    p
}

/// An installation whose bucket is `b`, found by trying ids.
fn installation_in(b: u8) -> String {
    (0..10_000)
        .map(|i| format!("inst-{i}"))
        .find(|id| bucket(id) == b)
        .expect("some id lands in every bucket")
}

#[test]
fn a_withdrawn_version_is_never_offered() {
    let index = parsed(vec![
        platform("3.1.0", "*", 100),
        withdrawn(platform("3.2.0", "*", 100), "breaks the lake"),
    ]);
    let offered = index
        .offer(&v("3.0.0"), "inst-1")
        .map(|p| p.version.to_string());
    assert_eq!(offered.as_deref(), Some("3.1.0"));
}

#[test]
fn withdrawn_must_also_be_paused_so_older_agents_skip_it() {
    let mut p = platform("3.2.0", "*", 100);
    p["withdrawn"] = json!({ "at": "2026-12-09T10:00:00Z", "reason": "x" });
    let err = Index::parse(&bytes(&index(1, vec![p]))).unwrap_err();
    assert!(matches!(err, IndexError::Invalid(m) if m.contains("not paused")));
}

#[test]
fn leaving_a_withdrawn_version_skips_the_rollout() {
    let late = installation_in(90);
    let index = parsed(vec![
        withdrawn(platform("3.1.0", "*", 100), "data loss"),
        platform("3.1.1", "*", 10),
    ]);
    // On the withdrawn 3.1.0, the 10 % rollout does not hold it back.
    let offered = index
        .offer(&v("3.1.0"), &late)
        .map(|p| p.version.to_string());
    assert_eq!(offered.as_deref(), Some("3.1.1"));
    // From 3.0.0 it does.
    assert_eq!(index.offer(&v("3.0.0"), &late), None);
}

#[test]
fn support_of_the_installed_version() {
    let mut ending = platform("3.1.0", "*", 100);
    ending["supported_until"] = json!("2026-12-31");
    let mut both = withdrawn(platform("3.2.0", "*", 100), "breaks the lake");
    both["supported_until"] = json!("2027-06-30");
    let index = parsed(vec![platform("3.0.0", "*", 100), ending, both]);
    assert_eq!(
        index.support(&v("3.0.0"), "2026-12-09"),
        Support::Supported { until: None }
    );
    let until = Some("2026-12-31".to_string());
    assert_eq!(
        index.support(&v("3.1.0"), "2026-12-31"),
        Support::Supported { until }
    );
    let s = index.support(&v("3.1.0"), "2027-01-01");
    assert_eq!(
        s,
        Support::Unsupported {
            until: "2026-12-31".into()
        }
    );
    assert!(s.warns());
    let s = index.support(&v("3.2.0"), "2026-12-09");
    assert!(matches!(&s, Support::Withdrawn { reason, .. } if reason == "breaks the lake"));
    assert!(s.warns());
    assert_eq!(index.support(&v("9.9.9"), "2026-12-09"), Support::Unlisted);
}

#[test]
fn supported_until_must_be_a_day() {
    for bad in ["2026-13-01", "2026-02-30", "26-12-01", "2026-12-1", "soon"] {
        let mut p = platform("3.1.0", "*", 100);
        p["supported_until"] = json!(bad);
        assert!(Index::parse(&bytes(&index(1, vec![p]))).is_err(), "{bad}");
    }
    assert!(is_date("2028-02-29") && !is_date("2027-02-29") && !is_date("2100-02-29"));
}

#[test]
fn the_new_fields_are_written_only_when_set() {
    let index = parsed(vec![platform("3.1.0", "*", 100)]);
    let text = serde_json::to_string(&index).unwrap();
    assert!(!text.contains("withdrawn") && !text.contains("supported_until"));
    let index = parsed(vec![withdrawn(platform("3.1.0", "*", 100), "r")]);
    let text = serde_json::to_string(&index).unwrap();
    assert!(text.contains("\"withdrawn\"") && text.contains("\"paused\":true"));
}
