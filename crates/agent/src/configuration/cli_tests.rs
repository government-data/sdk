//! `qd config apply|status` with a fake agent host and a fixture release.

use std::path::PathBuf;

use config_model::sha256_hex;

use super::cli::{parse_apply, run_apply, status, status_json, ApplyArgs, Checksum};
use super::tests::{archive, Fake};

fn args(rest: &[&str]) -> Result<(String, Checksum, bool, bool), String> {
    parse_apply(&rest.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

#[test]
fn apply_needs_an_archive_and_a_checksum() {
    let (archive, checksum, dry, yes) =
        args(&["c.tar.gz", "--sums", "SHA256SUMS", "--yes"]).unwrap();
    assert_eq!(archive, "c.tar.gz");
    assert_eq!(checksum, Checksum::Sums("SHA256SUMS".into()));
    assert!(!dry && yes);
    assert!(args(&["c.tar.gz"])
        .unwrap_err()
        .contains("no checksum, no apply"));
    assert!(args(&["--sha256", "ab"]).unwrap_err().contains("archive"));
    assert!(args(&["c.tar.gz", "--force"])
        .unwrap_err()
        .contains("--force"));
    let url = "https://github.com/o/r/releases/tag/v0.1.0";
    assert!(args(&[url, "--sha256", "ab"]).unwrap_err().contains("URL"));
}

/// The fixture release written with its `SHA256SUMS` in a folder of its own.
fn written(name: &str, bytes: &[u8], sum: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("qd-config-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("configuration-0.1.0.tar.gz");
    std::fs::write(&file, bytes).unwrap();
    let sums = dir.join("SHA256SUMS");
    std::fs::write(&sums, format!("{sum}  configuration-0.1.0.tar.gz\n")).unwrap();
    (file, sums)
}

#[test]
fn apply_shows_the_release_asks_and_applies() {
    let host = Fake::new();
    let bytes = archive("0.1.0", "dataset: people\n");
    let (file, sums) = written("ok", &bytes, &sha256_hex(&bytes));
    let a = ApplyArgs {
        archive: &file,
        checksum: Checksum::Sums(sums),
        dry_run: false,
        yes: false,
        operator: "operator",
    };
    let mut asked = String::new();
    let lines = run_apply(&host, &a, &mut |q| {
        asked = q.to_string();
        true
    })
    .unwrap();
    assert!(
        asked.contains("repository  example-org/example-config"),
        "{asked}"
    );
    assert!(asked.contains(&sha256_hex(&bytes)));
    assert!(
        lines.iter().any(|l| l == "release     0.1.0 done"),
        "{lines:?}"
    );
    let st = status(&host).unwrap();
    assert_eq!(st[0], "repository  example-org/example-config");
    assert_eq!(st[1], "release     0.1.0 done");
    // A summary, not the dashboards' raw JSON.
    assert!(
        st.iter().any(|l| l
            == "dashboards  1 objects (dashboards, charts and datasets) imported into bi-superset"),
        "{st:?}"
    );
    assert!(st.iter().all(|l| !l.contains('{')), "{st:?}");
    assert!(st.iter().any(|l| l.starts_with("applied by  ")), "{st:?}");
    // The whole state behind --json.
    let json = status_json(&host).unwrap().join("\n");
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["repository"], "example-org/example-config");
    assert_eq!(v["current"]["version"], "0.1.0");
    assert_eq!(
        v["current"]["dashboards"]["uuids"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_no_applies_nothing_and_a_wrong_sum_is_refused() {
    let host = Fake::new();
    let bytes = archive("0.1.0", "dataset: people\n");
    let (file, sums) = written("no", &bytes, &sha256_hex(&bytes));
    let mut a = ApplyArgs {
        archive: &file,
        checksum: Checksum::Sums(sums),
        dry_run: false,
        yes: false,
        operator: "operator",
    };
    assert_eq!(
        run_apply(&host, &a, &mut |_| false).unwrap_err(),
        "not applied"
    );
    assert!(host.state.borrow().current.is_none());
    a.checksum = Checksum::Given("0".repeat(64));
    let err = run_apply(&host, &a, &mut |_| true).unwrap_err();
    assert!(err.contains("SHA-256"), "{err}");
}

#[test]
fn a_dry_run_asks_nothing_and_prints_the_core_answer() {
    let host = Fake::new();
    let bytes = archive("0.1.0", "dataset: people\n");
    let (file, _) = written("dry", &bytes, &sha256_hex(&bytes));
    let a = ApplyArgs {
        archive: &file,
        checksum: Checksum::Given(sha256_hex(&bytes)),
        dry_run: true,
        yes: false,
        operator: "operator",
    };
    let lines = run_apply(&host, &a, &mut |_| panic!("a dry run asks nothing")).unwrap();
    assert!(
        lines.iter().any(|l| l == "dry run     checked"),
        "{lines:?}"
    );
}

#[test]
fn status_without_a_repository_says_how_to_set_it() {
    let host = Fake::new();
    *host.repository.borrow_mut() = None;
    let st = status(&host).unwrap();
    assert!(st[0].contains("qd config init"));
    assert_eq!(st[1], "release     none applied");
}
