use super::*;

fn root(name: &str) -> (PathBuf, Paths) {
    let dir = std::env::temp_dir().join(format!("agent-restore-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let paths = Paths::under(&dir);
    (dir, paths)
}

#[test]
fn a_backup_is_named_by_its_name_or_its_path_under_the_backups() {
    let (dir, paths) = root("named");
    let whole = paths.backups_dir().join("20261209T032257456Z");
    std::fs::create_dir_all(&whole).unwrap();
    std::fs::write(whole.join("databases"), "quality\n").unwrap();
    let cut = paths.backups_dir().join("20261209T040000000Z");
    std::fs::create_dir_all(&cut).unwrap();
    let elsewhere = dir.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("databases"), "quality\n").unwrap();

    assert_eq!(backup(&paths, None).unwrap(), None);
    let canonical = whole.canonicalize().unwrap();
    assert_eq!(
        backup(&paths, Some("20261209T032257456Z")).unwrap(),
        Some(canonical.clone())
    );
    assert_eq!(
        backup(&paths, Some(whole.to_str().unwrap())).unwrap(),
        Some(canonical)
    );
    let err = backup(&paths, Some("20261209T040000000Z")).unwrap_err();
    assert!(err.contains("not a whole backup"), "{err}");
    let err = backup(&paths, Some(elsewhere.to_str().unwrap())).unwrap_err();
    assert!(err.contains("not a backup of this installation"), "{err}");
    let err = backup(&paths, Some("../../../../elsewhere")).unwrap_err();
    assert!(err.contains("not a backup of this installation"), "{err}");
    assert!(backup(&paths, Some("nope")).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn status_names_the_command_only_when_critical() {
    let critical: State = serde_json::from_value(serde_json::json!({
        "phase": "critical",
        "target": { "version": "1.3.0", "modules": {}, "packages": [] },
        "previous": { "version": "1.2.0", "modules": {}, "packages": [] },
        "backup": "/var/lib/government-data/backups/20261209T032257456Z",
        "reason": "pg_restore failed",
        "installed_version": "1.2.0"
    }))
    .unwrap();
    let lines = status_lines(&critical);
    assert!(
        lines.contains("backup:   /var/lib/government-data/backups/20261209T032257456Z\n"),
        "{lines}"
    );
    assert!(lines.contains(HOW), "{lines}");
    assert!(lines.contains("qd restore BACKUP"), "{lines}");
    assert_eq!(status_lines(&State::new("1.2.0")), "");
}
