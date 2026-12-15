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

#[test]
fn a_critical_update_says_why_and_how_out() {
    let dir = root("critical");
    let paths = Paths::under(&dir);
    write(paths.installed_record(), RECORD);
    write(
        paths.state_file(),
        r#"{"phase": "critical",
            "target": {"version": "1.4.0", "modules": {}, "packages": []},
            "previous": {"version": "1.3.0", "modules": {}, "packages": []},
            "backup": "/var/lib/government-data/backups/20261209T032257456Z",
            "reason": "x",
            "installed_version": "1.3.0",
            "last": {"kind": "critical", "version": "1.4.0", "from": "1.3.0",
                     "detail": "restoring the backup did not work either",
                     "at": "2026-12-09T03:30:00Z"}}"#,
    );
    let out = report(&paths).unwrap();
    assert!(out.contains("phase:    critical (to 1.4.0)\n"), "{out}");
    assert!(
        out.contains("why:      restoring the backup did not work either\n"),
        "{out}"
    );
    assert!(out.contains("qd restore"), "{out}");
}

#[test]
fn a_failed_outcome_says_why_with_its_lines_indented() {
    let dir = root("why");
    let paths = Paths::under(&dir);
    write(paths.installed_record(), RECORD);
    write(
        paths.state_file(),
        r#"{"phase": "idle", "installed_version": "1.3.0", "last": {"kind": "rolled_back",
        "version": "1.4.0", "from": "1.3.0", "at": "2026-12-09T10:00:00Z",
        "detail": "could not apply: core: postgres exited.\n\nLast lines of core-postgres-1 (restarting):\nFATAL: incompatible"}}"#,
    );
    let out = report(&paths).unwrap();
    assert!(
        out.contains(
            "why:      could not apply: core: postgres exited.\n\n          \
             Last lines of core-postgres-1 (restarting):\n          FATAL: incompatible\n"
        ),
        "{out}"
    );
}

#[test]
fn a_withdrawn_version_and_an_urgent_one_are_said() {
    let dir = root("withdrawn");
    let paths = Paths::under(&dir);
    write(paths.installed_record(), RECORD);
    write(
        paths.state_file(),
        r#"{"phase": "idle", "installed_version": "1.3.0",
            "available": {"version": "1.3.2", "notes": "", "urgent": true},
            "support": {"status": "withdrawn", "reason": "loses rows", "update_to": "1.3.2"}}"#,
    );
    let out = report(&paths).unwrap();
    assert!(
        out.contains("support:  WARN 1.3.0 was withdrawn by its publisher: loses rows; update to 1.3.2 (qd update)\n"),
        "{out}"
    );
    assert!(out.contains("urgent:   1.3.2 does not wait"), "{out}");
}

#[test]
fn the_lake_path_is_said_during_and_after_an_update() {
    let dir = root("lake");
    let paths = Paths::under(&dir);
    write(paths.installed_record(), RECORD);
    write(
        paths.state_file(),
        r#"{"phase": "idle", "installed_version": "1.3.0",
        "lake": {"id": "update-1.4.0-1", "machine": "lake-2"},
        "last": {"kind": "updated", "version": "1.3.0", "from": "1.2.0",
        "at": "2026-12-09T10:00:00Z",
        "detail": "updated from 1.2.0 to 1.3.0\nLake: the copy on lake-2 was kept apart."}}"#,
    );
    let out = report(&paths).unwrap();
    assert!(
        out.contains("lake:     the copy on lake-2 is kept apart (update-1.4.0-1)\n"),
        "{out}"
    );
    assert!(
        out.contains("lake:     the copy on lake-2 was kept apart.\n"),
        "{out}"
    );
}
