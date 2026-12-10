//! `qd restore --from-remote NAME`: an off-host copy put back on a server
//! (decision 0029), most often a new one after the master was lost.
//!
//! The server must run the version the copy was taken at (`install.sh
//! --version`, same domain and machine name), with the target and the key
//! given (`qd backup remote set`, `qd backup key import`) and the service
//! stopped. Then, under the agent's lock:
//!
//! 1. the copy is read back into `/var/lib/quality-data/backups/NAME/`,
//!    every part's seal and every file's SHA-256 checked; a copy of
//!    another version or other modules is refused before anything stops;
//! 2. every module is stopped; the roles of the copy's `globals.sql` are
//!    applied to this server's PostgreSQL (the roles exist: their
//!    passwords become the copy's, which the restored `.env` and secrets
//!    hold; "already exists" is expected), then each database is dropped
//!    and made again from its dump and the modules' volumes and keys put
//!    back, as `qd restore` does;
//! 3. the restored CA signs this server's machine and the agent's
//!    certificate again (the core's `app-machine` and
//!    `updater-certificate`, as install.sh runs them), the internal entry
//!    point trusts it (`machines-ca.crt`) and the modules get the machine's
//!    copy;
//! 4. the modules start and are checked.
//!
//! A failure after step 2 began leaves every module stopped, as an
//! engine's failed restore does.

use std::path::{Path, PathBuf};

use updater::engine::Host;

use super::{copy, crypt::BackupKey, key_file, store, Target};
use crate::command::{Cmd, Runner};
use crate::host_ports::Compose;
use crate::paths::Paths;
use crate::postgres::Postgres;

/// The copy's versions against the installed ones: `Err` says what to
/// install.
pub fn check_versions(m: &copy::Manifest, about: &copy::About) -> Result<(), String> {
    if m.platform != about.platform {
        return Err(format!(
            "{} is a backup of platform {}, this server runs {}: install {} \
             (install.sh --version {}) and restore again",
            m.name, m.platform, about.platform, m.platform, m.platform
        ));
    }
    let theirs: Vec<&String> = m.modules.keys().collect();
    let ours: Vec<&String> = about.modules.keys().collect();
    if theirs != ours {
        return Err(format!(
            "{} holds the modules {}, this server runs {}: add or remove modules (qd \
             module add|remove) to match, then restore again",
            m.name,
            m.modules.keys().cloned().collect::<Vec<_>>().join(", "),
            about.modules.keys().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}

/// The copy `name` read back and checked into the backups' folder.
pub fn fetch(
    paths: &Paths,
    target: &Target,
    key: &BackupKey,
    store: &dyn store::Store,
    name: &str,
) -> Result<(PathBuf, copy::Manifest), String> {
    if !crate::postgres::is_backup_name(name) {
        return Err(format!(
            "{name:?} is not a backup's name (20261209T032257456Z)"
        ));
    }
    let backups = paths.backups_dir();
    let dest = backups.join(name);
    if dest.exists() {
        return Err(format!(
            "{} is already on this server: move it away to read the copy again",
            dest.display()
        ));
    }
    let m = copy::manifest(store, key, &target.prefix, name)?;
    check_versions(&m, &super::about(paths)?)?;
    let partial = backups.join(format!(".{name}.partial"));
    let _ = std::fs::remove_dir_all(&partial);
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&backups)
            .map_err(|e| format!("{}: {e}", backups.display()))?;
    }
    copy::download(store, key, &target.prefix, name, &partial)?;
    std::fs::rename(&partial, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok((dest, m))
}

/// The roles of the backup's `globals.sql` applied: errors of roles that
/// already exist are expected, so it does not stop at the first one.
pub fn restore_roles(p: &Postgres, backup: &Path) -> Result<(), String> {
    let globals = backup.join("globals.sql");
    if !globals.is_file() {
        return Err(format!("{} is missing", globals.display()));
    }
    let wait = p.wait_secs.to_string();
    let up = [
        "up",
        "--detach",
        "--no-build",
        "--wait",
        "--wait-timeout",
        &wait,
        &p.service,
    ];
    p.runner
        .run(&crate::compose::command(&p.install, &p.module, &up)?)?;
    // Without ON_ERROR_STOP: a role that exists is an error psql reports
    // and goes past; it fails only when it cannot run at all.
    let script = r#"psql -U "$POSTGRES_USER" -d postgres -q -f -"#;
    p.runner
        .run(&p.in_database(script, &[])?.stdin(&globals))
        .map_err(|e| format!("the backup's roles: {e}"))?;
    Ok(())
}

/// `key` of the core's `.env`.
fn core_env(install: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(install.join("core/.env")).ok()?;
    let prefix = format!("{key}=");
    text.lines()
        .filter_map(|l| l.trim().strip_prefix(prefix.as_str()))
        .map(|v| v.trim().trim_matches('"').to_string())
        .rfind(|v| !v.is_empty())
}

/// The agent's machine name: its certificate's CN, `updater` when it
/// cannot be read (install.sh's default).
fn updater_name(paths: &Paths) -> String {
    use x509_cert::der::DecodePem;
    std::fs::read_to_string(paths.internal_certificate())
        .ok()
        .and_then(|pem| x509_cert::Certificate::from_pem(pem.as_bytes()).ok())
        .and_then(|c| {
            c.tbs_certificate
                .subject
                .to_string()
                .split(',')
                .find_map(|part| part.trim().strip_prefix("CN=").map(str::to_string))
        })
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "updater".into())
}

/// A core first-start command, as install.sh's `oneshot` runs it: an
/// overlay of the package's PostgreSQL files with the command's profile.
pub fn oneshot(install: &Path, name: &str, args: &[&str]) -> Cmd {
    let core = install.join("core");
    let pg = core.join("current/infra/postgres");
    let mut all: Vec<String> = vec![
        "compose".into(),
        "--project-name".into(),
        "core".into(),
        "--env-file".into(),
        core.join(".env").display().to_string(),
        "--file".into(),
        pg.join("docker-compose.yml").display().to_string(),
        "--file".into(),
        pg.join("tls.yml").display().to_string(),
        "--file".into(),
        pg.join(format!("{name}.yml")).display().to_string(),
        "--profile".into(),
        name.into(),
        "run".into(),
        "--rm".into(),
        "--no-deps".into(),
        name.into(),
    ];
    all.extend(args.iter().map(|a| (*a).to_string()));
    Cmd::new("docker", all)
}

/// Step 3: this server's machine and the agent signed by the restored CA,
/// the internal entry point trusting it, the modules' copies of the
/// machine's certificate made again.
pub fn rebind(paths: &Paths, runner: &dyn Runner) -> Result<Vec<String>, String> {
    let install = paths.install_dir();
    let machine = core_env(install, "INTERNAL_DOMAIN")
        .ok_or("the restored core/.env names no INTERNAL_DOMAIN")?;
    let mut lines = Vec::new();
    let out = runner.run(&oneshot(
        install,
        "app-machine",
        &["--name", &machine, "--dir", "/run/qd-node"],
    ))?;
    lines.push(format!("app-machine: {}", out.trim()));
    let updater = updater_name(paths);
    let out = runner.run(&oneshot(
        install,
        "updater-certificate",
        &["--name", &updater, "--dir", "/run/qd-updater"],
    ))?;
    lines.push(format!("updater-certificate: {}", out.trim()));
    let ca = install.join("core/ca/ca.crt");
    let internal = paths.routes_dir();
    let staged = internal.join(".machines-ca.crt.new");
    std::fs::copy(&ca, &staged).map_err(|e| format!("{}: {e}", ca.display()))?;
    std::fs::rename(&staged, internal.join("machines-ca.crt"))
        .map_err(|e| format!("{}: {e}", internal.display()))?;
    lines.extend(crate::credentials::sync(paths)?);
    Ok(lines)
}

/// The whole restore of the copy `name`: what was done, one line each.
pub fn run(paths: &Paths, name: &str) -> Result<Vec<String>, String> {
    let target = Target::load(paths)?
        .ok_or("no target: qd backup remote set (the one the copies were made to)")?;
    let key = BackupKey::load(&key_file(paths))?;
    let s3 = store::S3::new(&target)?;
    let mut lines = Vec::new();
    let (dir, m) = fetch(paths, &target, &key, &s3, name)?;
    lines.push(format!(
        "read back {} ({} files, platform {}, installation {}), every file checked",
        dir.display(),
        m.files.len(),
        m.platform,
        m.installation
    ));
    let config = crate::config::Config::load(&paths.config_file())?;
    let pg = Postgres::new(paths, &config.helper_image());
    let compose = crate::compose::DockerCompose::new(paths);
    compose.stop()?;
    let restored = (|| {
        restore_roles(&pg, &dir)?;
        crate::host::Database::restore(&pg, &dir)?;
        let mut done = vec!["databases, volumes and keys restored".to_string()];
        done.extend(rebind(paths, &crate::command::System)?);
        Ok::<_, String>(done)
    })();
    match restored {
        Ok(done) => lines.extend(done),
        Err(e) => {
            let _ = compose.stop();
            return Err(format!(
                "{e}; every module is left stopped (the copy stays in {})",
                dir.display()
            ));
        }
    }
    let started = crate::service::assemble(paths).and_then(|host| {
        host.start()?;
        host.healthy(None)
    });
    started.map_err(|e| {
        format!(
            "{}; the data is restored but the modules did not start: {e}",
            lines.join("; ")
        )
    })?;
    lines.push("every module started and healthy".into());
    Ok(lines)
}
