//! The development mode's switch as `qsdk` reads it (decision 0023): said
//! loudly, never the real outputs' default, and a bad value refused.

use std::process::Command;

fn qsdk(endpoint: &str, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_qsdk"))
        .args(args)
        .env("QD_DEV_AWS_ENDPOINT", endpoint)
        // Never the person's own outputs file.
        .env("HOME", std::env::temp_dir())
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn new_installation_in_the_development_mode_needs_its_outputs_file() {
    let (ok, err) = qsdk(
        "http://127.0.0.1:4566",
        &[
            "new-installation",
            "--domain",
            "q.test",
            "--entity",
            "Entity",
        ],
    );
    assert!(!ok);
    assert!(err.contains("DEVELOPMENT MODE"), "{err}");
    assert!(err.contains("--outputs is required"), "{err}");
}

#[test]
fn a_switch_that_is_not_an_endpoint_is_refused() {
    let (ok, err) = qsdk(
        "127.0.0.1:4566",
        &[
            "new-installation",
            "--domain",
            "q.test",
            "--entity",
            "Entity",
        ],
    );
    assert!(!ok);
    assert!(err.contains("QD_DEV_AWS_ENDPOINT"), "{err}");
    assert!(!err.contains("DEVELOPMENT MODE"), "{err}");
}
