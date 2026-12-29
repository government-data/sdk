use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::configuration::state::{ConfigPhase, ConfigState, Current};

fn args(v: &[&str]) -> Result<SeedArgs, String> {
    parse(&v.iter().map(ToString::to_string).collect::<Vec<_>>())
}

fn current(phase: ConfigPhase) -> Current {
    Current {
        version: "0.1.2".into(),
        sha256: "ab".repeat(32),
        repository: "example-org/example-config".into(),
        source_tag: "v0.1.2".into(),
        source_commit: "cd".repeat(20),
        operator: "root".into(),
        phase,
        detail: String::new(),
        main_commit: None,
        dashboards: None,
        reported: false,
        staged: false,
        dashboards_request: None,
    }
}

#[test]
fn only_the_server_is_needed() {
    let a = args(&["--server", "10.0.0.9"]).unwrap();
    assert_eq!(a.server, "10.0.0.9");
    assert_eq!(a.reader, "qd_reader");
    assert_eq!(
        kit_args(&a, "configuration-0.1.2.tar.gz"),
        [
            "seed",
            "--agent",
            "--release",
            "/release/configuration-0.1.2.tar.gz",
            "--sums",
            "/release/SHA256SUMS",
            "--server",
            "10.0.0.9",
            "--reader",
            "qd_reader"
        ]
    );
    assert!(args(&[]).unwrap_err().contains("needs --server"));
    assert!(args(&["--server"]).unwrap_err().contains("--server needs"));
}

#[test]
fn every_option_reaches_the_kit() {
    let a = args(&[
        "--server",
        "sql.local",
        "--port",
        "1434",
        "--sql-user",
        "sower",
        "--source-host",
        "10.80.0.1",
        "--until",
        "3",
        "--rebuild",
        "--dry-run",
        "--yes",
    ])
    .unwrap();
    let k = kit_args(&a, "c.tar.gz").join(" ");
    for part in [
        "--port 1434",
        "--sql-user sower",
        "--source-host 10.80.0.1",
        "--until 3",
        "--reader qd_reader",
        "--rebuild",
        "--dry-run",
        "--yes",
    ] {
        assert!(k.contains(part), "{part}: {k}");
    }
    let undo = args(&["--server", "s", "--undo", "--to", "1"]).unwrap();
    let k = kit_args(&undo, "c.tar.gz").join(" ");
    assert!(k.ends_with("--undo --to 1"), "{k}");
    assert!(!k.contains("--reader"), "undoing makes no reader: {k}");
    assert!(args(&["--server", "s", "--to", "1"])
        .unwrap_err()
        .contains("--undo"));
}

#[test]
fn what_is_not_an_address_or_a_login_is_refused() {
    for bad in [
        &["--server", "a b"][..],
        &["--server", "s;rm"],
        &["--server", "s", "--reader", "qd-reader;"],
        &["--server", "s", "--source-host", "h/x"],
        &["--server", "s", "--port", "x"],
        &["--server", "s", "--platform", "https://x"],
    ] {
        assert!(args(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn the_seed_comes_from_the_applied_release_only() {
    let mut s = ConfigState::default();
    assert!(applied(&s).unwrap_err().contains("config apply"));
    for (phase, ok) in [
        (ConfigPhase::Done, true),
        (ConfigPhase::Dashboards, true),
        (ConfigPhase::Approved, false),
        (ConfigPhase::Received, false),
        (ConfigPhase::Refused, false),
    ] {
        s.current = Some(current(phase));
        assert_eq!(applied(&s).is_ok(), ok, "{phase:?}");
    }
}

#[test]
fn the_container_is_read_only_offline_from_logs_and_on_the_host_network() {
    let d = docker_args(Path::new("/tmp/x")).join(" ");
    for part in [
        "--rm",
        "-i",
        "--network host",
        "--read-only",
        "--cap-drop ALL",
        "no-new-privileges",
        "--log-driver none",
        "qd.logs=off",
        "/tmp/x:/release:ro",
    ] {
        assert!(d.contains(part), "{part}: {d}");
    }
}

#[test]
fn passwords_are_asked_or_read_from_a_private_file() {
    let a = args(&["--server", "s"]).unwrap();
    let mut asked = Vec::new();
    let mut ask = |p: &str| {
        asked.push(p.to_string());
        Ok(format!("pw{}", asked.len()))
    };
    let first = secrets(&a, &mut ask).unwrap();
    assert_eq!(
        first,
        json!({"secrets": {"sql_password": "pw1", "reader_password": "pw2"}})
    );
    assert_eq!(asked.len(), 2);
    assert!(asked[0].contains("of sa"));

    let dir = std::env::temp_dir().join(format!("qd-seed-creds-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("creds");
    std::fs::write(&file, "# kept\nsql_password=from-file\nother=x\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut a = args(&["--server", "s", "--undo"]).unwrap();
    a.credentials_file = Some(file.clone());
    let mut never = |_: &str| -> Result<String, String> { panic!("asked") };
    assert!(secrets(&a, &mut never).unwrap_err().contains("chmod 600"));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        secrets(&a, &mut never).unwrap(),
        json!({"secrets": {"sql_password": "from-file"}})
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_mounted_folder_holds_the_archive_and_its_sums_and_goes() {
    let bytes = b"not really a tar.gz";
    let mut c = current(ConfigPhase::Done);
    c.sha256 = config_model::sha256_hex(bytes);
    let base = std::env::temp_dir().join(format!("qd-seed-mount-{}", std::process::id()));
    let (m, name) = mount(&base.join("seed"), &c, bytes).unwrap();
    assert!(m.0.starts_with(&base), "made under the agent's state");
    assert_eq!(name, "configuration-0.1.2.tar.gz");
    let sums = std::fs::read_to_string(m.0.join("SHA256SUMS")).unwrap();
    assert_eq!(config_model::sums::sum_for(&sums, &name).unwrap(), c.sha256);
    assert_eq!(std::fs::read(m.0.join(&name)).unwrap(), bytes);
    let dir = m.0.clone();
    drop(m);
    assert!(!dir.exists());
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn the_last_line_says_what_the_run_did() {
    let line = |v: &[&str]| ended(&args(v).unwrap(), "0.1.2", 5);
    assert_eq!(
        line(&["--server", "s"]),
        "seed        configuration 0.1.2 sown (5 platform call(s))"
    );
    assert!(line(&["--server", "s", "--dry-run"]).contains("0.1.2 checked, nothing changed"));
    assert!(line(&["--server", "s", "--undo", "--to", "0", "--dry-run"]).contains("checked"));
    assert!(line(&["--server", "s", "--undo", "--to", "0"]).contains("0.1.2 undone"));
}
