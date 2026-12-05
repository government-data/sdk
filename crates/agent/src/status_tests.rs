use std::path::PathBuf;

use super::report;
use crate::paths::Paths;

fn root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("agent-status-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

const RECORD: &str = r#"{
  "version": "1.3.0",
  "modules": {
    "core": { "version": "1.3.0", "images": {} },
    "docs": { "version": "0.2.0", "images": {} }
  },
  "order": ["core", "docs"]
}"#;

#[test]
fn nothing_installed_is_an_error() {
    let dir = root("none");
    let err = report(&Paths::under(&dir)).unwrap_err();
    assert!(err.contains("nothing is installed"), "{err}");
}

#[test]
fn an_installation_shows_its_version_phase_and_modules() {
    let dir = root("installed");
    let paths = Paths::under(&dir);
    write(paths.installed_record(), RECORD);
    write(
        paths.state_file(),
        r#"{"phase": "idle", "installed_version": "1.3.0"}"#,
    );
    let out = report(&paths).unwrap();
    assert!(out.contains("version:  1.3.0\n"), "{out}");
    assert!(out.contains("phase:    idle\n"), "{out}");
    assert!(
        out.contains("modules:\n  core 1.3.0\n  docs 0.2.0\n"),
        "{out}"
    );
}

#[test]
fn an_install_in_progress_and_no_state_file_are_said() {
    let dir = root("installing");
    let paths = Paths::under(&dir);
    write(
        paths.install_progress(),
        r#"{"version": "1.3.0", "step": "verify"}"#,
    );
    let out = report(&paths).unwrap();
    assert!(
        out.contains("install:  1.3.0 in progress, next step verify\n"),
        "{out}"
    );
    assert!(out.contains("no state file yet"), "{out}");
    assert!(!out.contains("modules:"), "{out}");
}
