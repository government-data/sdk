//! The installation's files backed up and put back on a new server.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use super::*;

fn root(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("agent-inst-files-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(path: &Path, text: &str, mode: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn roots<'a>(install: &'a Path, config: &'a Path, data: &'a Path) -> Roots<'a> {
    Roots {
        install,
        config,
        data,
    }
}

/// A master's folders: the core with its CA, a module with secrets, a
/// module's version folder and machine copy (left out), a module without
/// a `.env` (left out), the configuration releases the agent applied
/// (kept) beside its other state (left out).
fn installation(base: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let install = base.join("opt");
    let config = base.join("etc");
    let data = base.join("var");
    put(
        &data.join("configuration/state.json"),
        "{\"version\":\"0.1.0\"}",
        0o644,
    );
    put(
        &data.join("configuration/releases/0.1.0/configuration.yaml"),
        "datasets: []",
        0o644,
    );
    put(&data.join("updater/installed.json"), "{}", 0o600);
    put(&install.join("core/.env"), "APP_DB_PASSWORD=a\n", 0o600);
    put(
        &install.join("core/secrets/database_url"),
        "postgres://",
        0o400,
    );
    put(&install.join("core/ca/ca.key"), "KEY", 0o600);
    put(&install.join("core/ca/ca.crt"), "CRT", 0o644);
    put(&install.join("core/certs/local.crt"), "WEB", 0o644);
    put(
        &install.join("core/1.4.0/compose.yml"),
        "services: {}",
        0o644,
    );
    put(&install.join("core/machine/machine.pem"), "M", 0o600);
    put(
        &install.join("quality/.env"),
        "QD_LAKE_NAME=lake-1\n",
        0o600,
    );
    put(&install.join("quality/secrets/db-password"), "pw", 0o400);
    put(&install.join("quality/secrets/nested/x"), "y", 0o400);
    put(&install.join("quality/ca.crt"), "CRT", 0o444);
    std::fs::create_dir_all(install.join("docs/0.8.3")).unwrap();
    put(&config.join("configuration.yaml"), "repo: x\n", 0o644);
    put(&config.join("agent.toml"), "installation = \"i\"\n", 0o644);
    (install, config, data)
}

#[test]
fn every_env_secret_ca_and_web_certificate_is_backed_up_and_nothing_else() {
    let base = root("chosen");
    let (install, config, data) = installation(&base);
    let dir = base.join("backup");
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(back_up(&roots(&install, &config, &data), &dir).unwrap(), 11);
    let l = list(&dir).unwrap().unwrap();
    let paths: Vec<&str> = l.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "core/.env",
            "core/secrets/database_url",
            "core/ca/ca.crt",
            "core/ca/ca.key",
            "core/certs/local.crt",
            "quality/.env",
            "quality/secrets/db-password",
            "quality/secrets/nested/x",
            "configuration.yaml",
            "configuration/releases/0.1.0/configuration.yaml",
            "configuration/state.json",
        ]
    );
    assert!(l
        .files
        .iter()
        .any(|f| f.root == Root::Data && f.path == "configuration/state.json"));
    let key = l.files.iter().find(|f| f.path == "core/ca/ca.key").unwrap();
    assert_eq!(key.mode, 0o600);
    let dirs: Vec<&str> = l.dirs.iter().map(|d| d.path.as_str()).collect();
    assert!(dirs.contains(&"quality/secrets/nested"), "{dirs:?}");
    assert!(!dirs
        .iter()
        .any(|d| d.contains("1.4.0") || d.contains("machine") || d.contains("updater")));
    // The copies are private whatever the original's mode.
    assert_eq!(
        mode(&dir.join("installation/opt/core/certs/local.crt")),
        0o600
    );
}

#[test]
fn a_new_server_gets_each_file_and_folder_as_it_was() {
    let base = root("restore");
    let (install, config, data) = installation(&base);
    std::fs::set_permissions(
        install.join("core/ca"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let dir = base.join("backup");
    std::fs::create_dir_all(&dir).unwrap();
    back_up(&roots(&install, &config, &data), &dir).unwrap();
    let new = base.join("new");
    let (i2, c2, d2) = (new.join("opt"), new.join("etc"), new.join("var"));
    // install.sh made a core .env of its own: the backup's replaces it.
    put(&i2.join("core/.env"), "APP_DB_PASSWORD=new\n", 0o600);
    assert_eq!(restore(&dir, &roots(&i2, &c2, &d2)).unwrap(), 11);
    assert_eq!(
        std::fs::read_to_string(i2.join("core/.env")).unwrap(),
        "APP_DB_PASSWORD=a\n"
    );
    assert_eq!(
        std::fs::read_to_string(i2.join("core/ca/ca.key")).unwrap(),
        "KEY"
    );
    assert_eq!(mode(&i2.join("core/secrets/database_url")), 0o400);
    assert_eq!(mode(&i2.join("core/ca")), 0o700);
    assert_eq!(mode(&i2.join("quality/secrets/nested/x")), 0o400);
    assert_eq!(
        std::fs::read_to_string(c2.join("configuration.yaml")).unwrap(),
        "repo: x\n"
    );
    assert!(!c2.join("agent.toml").exists());
    // `qd config status` reads the release applied before the restore.
    assert_eq!(
        std::fs::read_to_string(d2.join("configuration/state.json")).unwrap(),
        "{\"version\":\"0.1.0\"}"
    );
    assert!(!d2.join("updater").exists());
    assert!(!i2.join("core/machine").exists());
}

#[test]
fn a_backup_from_before_or_a_path_out_of_the_installation_is_refused() {
    let base = root("refused");
    let dir = base.join("backup");
    std::fs::create_dir_all(&dir).unwrap();
    let (opt, etc, var) = (base.join("opt"), base.join("etc"), base.join("var"));
    let e = restore(&dir, &roots(&opt, &etc, &var)).unwrap_err();
    assert!(e.contains("from before"), "{e}");
    let bad = List {
        dirs: vec![],
        files: vec![Entry {
            root: Root::Install,
            path: "../etc/shadow".into(),
            uid: 0,
            gid: 0,
            mode: 0o600,
        }],
    };
    std::fs::write(dir.join(LIST), serde_json::to_vec(&bad).unwrap()).unwrap();
    let e = restore(&dir, &roots(&opt, &etc, &var)).unwrap_err();
    assert!(e.contains("not a path under"), "{e}");
}
