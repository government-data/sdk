//! `qd restore --from-remote NAME`: an off-host copy put back on a server
//! (decision 0034), most often a new one after the master was lost.
//!
//! The server must run the version the copy was taken at (`install.sh
//! --version`, same domain and machine name), with the target and the key
//! given (`qd backup remote set`, `qd backup key import`) and the service
//! stopped. Then, under the agent's lock:
//!
//! 1. the copy is read back into `/var/lib/government-data/backups/NAME/`,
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
//!
//! On a new server (decision 0034) the restore is the install itself
//! (`install.sh --restore-from KIT`), in three steps the installer runs:
//! `--stage` before anything is installed (the copy read back, the
//! installation's files put in place: every module's `.env` and secrets,
//! the CA, the web's certificate; the version to install is the copy's),
//! `--databases` once the release is prepared and PostgreSQL started
//! (the modules' volumes made and filled before any module ran, then the
//! roles and the databases), `--finish` once installed. The core then
//! starts on the restored database and CA: the joined machines it lists
//! and the certificates they hold are the ones it knows.

use std::path::{Path, PathBuf};

use updater::engine::Host;

use serde::{Deserialize, Serialize};

use super::{copy, crypt::BackupKey, key_file, store, Target, Which};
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

/// The copy `name`, or the newest whole one for `latest`.
pub fn resolve(store: &dyn store::Store, prefix: &str, name: &str) -> Result<String, String> {
    if name != "latest" {
        return Ok(name.to_string());
    }
    super::retention::remotes(store, prefix)?
        .into_iter()
        .rev()
        .find(|r| r.whole)
        .map(|r| r.name)
        .ok_or_else(|| "no whole copy at the target".to_string())
}

/// The copy `name` read back and checked into the backups' folder; on an
/// installed server it must be of the installed versions, on a new one
/// (`installed` false) of this installation.
pub fn fetch(
    paths: &Paths,
    target: &Target,
    key: &BackupKey,
    store: &dyn store::Store,
    name: &str,
    installed: bool,
) -> Result<(PathBuf, copy::Manifest), String> {
    if !crate::postgres::is_backup_name(name) {
        return Err(format!(
            "{name:?} is not a backup's name (20261209T032257456Z)"
        ));
    }
    let backups = paths.backups_dir();
    let dest = backups.join(name);
    let m = copy::manifest(store, key, &target.prefix, name)?;
    if installed {
        check_versions(&m, &super::about(paths)?)?;
    } else if let Some(here) = installation_here(paths) {
        if here != m.installation {
            return Err(format!(
                "{name} is a backup of {}, this server is {here}: nothing was changed",
                m.installation
            ));
        }
    }
    if dest.exists() {
        // The copy of a backup this server took (`latest` most often): its
        // sealed manifest read from the target says what each file is; the
        // local files are checked against it rather than read again.
        same_as_copy(&dest, &m).map_err(|e| {
            format!(
                "{} is already on this server and is not the target's copy ({e}): move it \
                 away to read the copy again",
                dest.display()
            )
        })?;
        tracing::info!(
            backup = %name,
            files = m.files.len(),
            "the copy is already on this server: every file checked against the target's manifest"
        );
        return Ok((dest, m));
    }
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

/// Whether the backup in `dir` holds every file of the manifest `m`, with
/// its size and SHA-256.
pub fn same_as_copy(dir: &Path, m: &copy::Manifest) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    for f in &m.files {
        let path = dir.join(&f.path);
        let mut file =
            std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (mut hash, mut size, mut buf) = (Sha256::new(), 0u64, vec![0u8; 1 << 20]);
        loop {
            let n = file
                .read(&mut buf)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            size += n as u64;
        }
        let sum = hex::encode(hash.finalize());
        if size != f.size || sum != f.sha256 {
            return Err(format!("{} differs from the copy", f.path));
        }
    }
    if !dir.join("databases").is_file() {
        return Err("no `databases` list".into());
    }
    Ok(())
}

/// `agent.toml`'s installation, read alone.
fn installation_here(paths: &Paths) -> Option<String> {
    std::fs::read_to_string(paths.config_file())
        .ok()
        .and_then(|t| toml::from_str::<toml::Value>(&t).ok())
        .and_then(|v| v.get("installation")?.as_str().map(str::to_string))
        .filter(|i| !i.is_empty())
}

/// The roles of the backup's `globals.sql` applied: errors of roles that
/// already exist are expected, so it does not stop at the first one.
pub fn restore_roles(p: &Postgres, backup: &Path) -> Result<(), String> {
    let globals = backup.join("globals.sql");
    if !globals.is_file() {
        return Err(format!("{} is missing", globals.display()));
    }
    p.start()?;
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

/// The target, the key and the store a restore reads from.
fn open(
    paths: &Paths,
    from: Option<Which>,
) -> Result<(Which, Target, BackupKey, store::S3), String> {
    let (which, target) = super::restore_target(paths, from)?;
    let key = BackupKey::load(&key_file(paths))?;
    let s3 = store::S3::new(&target)?;
    Ok((which, target, key, s3))
}

/// The whole restore of the copy `name` on an installed server: what was
/// done, one line each.
pub fn run(paths: &Paths, name: &str, from: Option<Which>) -> Result<Vec<String>, String> {
    let (which, target, key, s3) = open(paths, from)?;
    let name = resolve(&s3, &target.prefix, name)?;
    let mut lines = Vec::new();
    let (dir, m) = fetch(paths, &target, &key, &s3, &name, true)?;
    lines.push(format!(
        "read back {} from the {} target ({} files, platform {}, installation {}), every \
         file checked",
        dir.display(),
        which.name(),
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
        if crate::installation_files::list(&dir)?.is_some() {
            let n = crate::installation_files::restore(
                &dir,
                &crate::installation_files::Roots::of(paths),
            )?;
            done.push(format!("{n} of the installation's files restored"));
        }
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

/// A new server's restore under way (decision 0034): which copy, of which
/// version, and its last step done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restoring {
    pub name: String,
    pub platform: String,
    pub installation: String,
    pub from: String,
    /// `staged`, then `databases`.
    pub step: String,
}

impl Restoring {
    pub fn file(paths: &Paths) -> PathBuf {
        paths.data_dir().join("offsite/restoring.json")
    }

    pub fn load(paths: &Paths) -> Result<Option<Self>, String> {
        let f = Self::file(paths);
        match std::fs::read(&f) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| format!("{}: {e}", f.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", f.display())),
        }
    }

    fn save(&self, paths: &Paths) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        super::write_secret(&Self::file(paths), &json)
    }
}

/// `--stage`, a new server's first step: the copy read back and checked,
/// the installation's files put in place. Nothing is installed yet.
pub fn stage(paths: &Paths, name: &str, from: Option<Which>) -> Result<Vec<String>, String> {
    if paths.installed_record().exists() {
        return Err(format!(
            "{} exists: this server is installed; qd restore --from-remote {name} (without \
             --stage) restores it",
            paths.installed_record().display()
        ));
    }
    if let Some(r) = Restoring::load(paths)? {
        return Ok(vec![format!(
            "{} (platform {}) is already staged from the {} target; step {}",
            r.name, r.platform, r.from, r.step
        )]);
    }
    let (which, target, key, s3) = open(paths, from)?;
    let name = resolve(&s3, &target.prefix, name)?;
    let t = std::time::Instant::now();
    let (dir, m) = fetch(paths, &target, &key, &s3, &name, false)?;
    let bytes: u64 = m.files.iter().map(|f| f.size).sum();
    tracing::info!(
        backup = %name,
        files = m.files.len(),
        bytes,
        duration_ms = crate::log_tail::millis(t),
        "a copy read back for a new server"
    );
    let n = crate::installation_files::restore(&dir, &crate::installation_files::Roots::of(paths))?;
    let r = Restoring {
        name: name.clone(),
        platform: m.platform.clone(),
        installation: m.installation.clone(),
        from: which.name().into(),
        step: "staged".into(),
    };
    r.save(paths)?;
    Ok(vec![
        format!(
            "read back {name} from the {} target {} ({} files, {bytes} bytes, platform {}, \
             installation {}), every part and file checked",
            which.name(),
            target.describe(),
            m.files.len(),
            m.platform,
            m.installation
        ),
        format!("{n} of the installation's files put in place"),
        format!("install platform {} now; its databases follow", m.platform),
    ])
}

/// `--databases`, once the release is prepared and PostgreSQL started:
/// the modules' volumes made and filled, then the roles and databases.
pub fn databases(paths: &Paths) -> Result<Vec<String>, String> {
    let mut r = Restoring::load(paths)?
        .ok_or("no restore staged here (qd restore --from-remote NAME --stage)")?;
    if r.step == "databases" {
        return Ok(vec![format!(
            "{}: its databases are restored already",
            r.name
        )]);
    }
    let dir = paths.backups_dir().join(&r.name);
    let config = crate::config::Config::load(&paths.config_file())?;
    let helper = config.helper_image();
    let t = std::time::Instant::now();
    let volumes = restore_volumes(&dir, &helper, &crate::command::System)?;
    let mut pg = Postgres::new(paths, &helper);
    pg.accepting_only = true;
    restore_roles(&pg, &dir)?;
    pg.restore_databases(&dir)?;
    tracing::warn!(
        backup = %r.name,
        volumes,
        duration_ms = crate::log_tail::millis(t),
        "a new server's volumes and databases restored"
    );
    r.step = "databases".into();
    r.save(paths)?;
    Ok(vec![format!(
        "{}: {volumes} volumes, the roles and every database restored",
        r.name
    )])
}

/// `--finish`, once installed: the restore is over; what is left to the
/// person.
pub fn finish(paths: &Paths) -> Result<Vec<String>, String> {
    let Some(r) = Restoring::load(paths)? else {
        return Ok(vec!["no restore under way".into()]);
    };
    if r.step != "databases" {
        return Err(format!(
            "{} is staged but its databases were not restored (step {}): run the install again",
            r.name, r.step
        ));
    }
    let f = Restoring::file(paths);
    std::fs::remove_file(&f).map_err(|e| format!("{}: {e}", f.display()))?;
    let mut lines = vec![format!(
        "{} restored on this server (platform {})",
        r.name, r.platform
    )];
    let old: Option<serde_json::Value> = std::fs::read(super::kit::imported_file(paths))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let serial = old
        .as_ref()
        .and_then(|k| k["enrolment_serial"].as_str())
        .filter(|s| !s.is_empty());
    if let Some(serial) = serial {
        lines.push(format!(
            "the lost server's enrolment (serial {serial}) can still read the releases: \
             revoke it where the installations' CA is kept (qsdk revoke --ca-cert FILE \
             --ca-key FILE --trust-anchor-arn ARN --serial {serial})"
        ));
    }
    if let Some(serial) = old
        .as_ref()
        .and_then(|k| k["certificate_serial"].as_str())
        .filter(|s| !s.is_empty())
    {
        lines.push(format!(
            "the kit's agent certificate ({serial}) is revoked: the lake's backups path and \
             the core refuse it once the lake machines have the list (within two minutes)"
        ));
    }
    // Asked for already by `--moved`, before the modules were provisioned.
    let asked = Restoring::file(paths).with_file_name(REPOINT_ASKED);
    if asked.exists() {
        let _ = std::fs::remove_file(&asked);
    } else if let Some((was, now)) = moved_from(paths, old.as_ref()) {
        lines.extend(repoint_lines(paths, &was, &now));
    }
    lines.push(
        "export a new recovery kit (qd backup kit --out FILE): this server's certificate \
         and the backups' lake secret are new, the old kit no longer reaches the copies"
            .into(),
    );
    Ok(lines)
}

/// Marks that `--moved` printed the joined machines' commands (beside the
/// restore's state; `--finish` removes it).
const REPOINT_ASKED: &str = "repoint-asked";

/// The lost master's address (the kit's) and this one's, when they differ.
fn moved_from(paths: &Paths, kit: Option<&serde_json::Value>) -> Option<(String, String)> {
    let was = kit?["address"]
        .as_str()
        .filter(|a| !a.is_empty())?
        .to_string();
    let now = core_env(paths.install_dir(), "QD_CORE_ADDRESS")?;
    (was != now).then_some((was, now))
}

/// `--moved`, once the restored core runs and before the modules are
/// provisioned: on a new address, the joined machines must be pointed at
/// it first (the lake's services reach the core and its sign-in by the
/// master's names), so the commands are printed once and the install stops
/// for them (install.sh exits 12, a second run resumes). Nothing when the
/// address is the kit's or the commands were printed already.
pub fn moved(paths: &Paths) -> Result<Vec<String>, String> {
    if Restoring::load(paths)?.is_none() {
        return Ok(Vec::new());
    }
    let asked = Restoring::file(paths).with_file_name(REPOINT_ASKED);
    if asked.exists() {
        return Ok(Vec::new());
    }
    let kit: Option<serde_json::Value> = std::fs::read(super::kit::imported_file(paths))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let Some((was, now)) = moved_from(paths, kit.as_ref()) else {
        return Ok(Vec::new());
    };
    let lines = repoint_lines(paths, &was, &now);
    std::fs::write(&asked, b"").map_err(|e| format!("{}: {e}", asked.display()))?;
    Ok(lines)
}

/// The master moved from `was` to `now`: one command per joined machine,
/// which points it at the new address once the core there answers it with
/// the installation's CA (`qd-node repoint`, no join).
pub fn repoint_lines(paths: &Paths, was: &str, now: &str) -> Vec<String> {
    let master = core_env(paths.install_dir(), "INTERNAL_DOMAIN").unwrap_or_default();
    let mut lines = vec![format!(
        "this master is at {now}, the lost one was at {was}: point every joined machine at it \
         (its names {master}, lakegate.{master}, trino.{master} in the DNS, or on each \
         machine as below)"
    )];
    let listed = crate::config::Config::load(&paths.config_file())
        .ok()
        .and_then(|c| c.api)
        .ok_or_else(|| "no [api] in agent.toml".to_string())
        .and_then(|s| crate::api::UpdaterApi::from_settings(&s, paths))
        .and_then(|api| {
            // Right after its certificate the core's internal entry point
            // may not answer yet: a minute at most.
            let mut tries = 0;
            loop {
                match api.machines() {
                    Err(e) if tries < 12 => {
                        tracing::info!(error = %e, "the joined machines: the core does not answer yet");
                        tries += 1;
                        std::thread::sleep(std::time::Duration::from_secs(5));
                    }
                    done => break done,
                }
            }
        });
    match listed {
        Ok(hosts) => {
            let joined: Vec<_> = hosts
                .iter()
                .filter(|h| !h.names.iter().any(|n| n.eq_ignore_ascii_case(&master)))
                .filter_map(|h| h.names.first().map(|n| (n, &h.address)))
                .collect();
            if joined.is_empty() {
                lines.push("no joined machine is listed".into());
            }
            for (name, address) in joined {
                lines.push(repoint_command(name, address, now));
            }
        }
        Err(e) => lines.push(format!(
            "the joined machines are not listed ({e}): on each, sudo qd-node repoint {now}"
        )),
    }
    lines
}

/// What to run on the joined machine `name` (at `address`).
pub fn repoint_command(name: &str, address: &str, now: &str) -> String {
    format!("  on {name} ({address}): sudo qd-node repoint {now}")
}

/// Each volume `modules.json` lists made (by its Docker name and Compose
/// labels, [`crate::installation_files::VOLUMES`]) and filled from its
/// archive, before any container of it exists: how many.
pub fn restore_volumes(dir: &Path, helper: &str, runner: &dyn Runner) -> Result<usize, String> {
    use crate::module_data::Piece;
    let list = dir.join(crate::module_data::LIST);
    let pieces: Vec<Piece> = match std::fs::read(&list) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", list.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("{}: {e}", list.display())),
    };
    let names = crate::installation_files::volumes(dir)?;
    let mut n = 0;
    for p in &pieces {
        let Piece::Volume {
            module, path, file, ..
        } = p
        else {
            continue;
        };
        let (name, labels) = match names.iter().find(|v| &v.file == file) {
            Some(v) => (v.name.clone(), v.labels.clone()),
            None => {
                // `modules/<module>/volumes/<volume>.tar`: Compose's name.
                let volume = Path::new(file)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| format!("{file}: no volume's name"))?;
                let labels = [
                    ("com.docker.compose.project".to_string(), module.clone()),
                    ("com.docker.compose.volume".to_string(), volume.to_string()),
                ]
                .into();
                (format!("{module}_{volume}"), labels)
            }
        };
        let there = runner
            .run(&Cmd::new("docker", ["volume", "inspect", name.as_str()]))
            .is_ok();
        if !there {
            let mut args: Vec<String> = vec!["volume".into(), "create".into()];
            for (k, v) in &labels {
                args.push("--label".into());
                args.push(format!("{k}={v}"));
            }
            args.push(name.clone());
            runner
                .run(&Cmd::new("docker", args))
                .map_err(|e| format!("making the volume {name}: {e}"))?;
        }
        let mount = format!("{name}:{path}");
        let base = |entry: &str| -> Vec<String> {
            [
                "run",
                "--rm",
                "--network",
                "none",
                "--user",
                "0:0",
                "-v",
                mount.as_str(),
                "--entrypoint",
                entry,
            ]
            .iter()
            .map(|s| (*s).to_string())
            .collect()
        };
        let mut empty = base("find");
        empty.extend([
            helper.into(),
            path.clone(),
            "-mindepth".into(),
            "1".into(),
            "-delete".into(),
        ]);
        runner
            .run(&Cmd::new("docker", empty))
            .map_err(|e| format!("emptying the volume {name}: {e}"))?;
        let parent = Path::new(path)
            .parent()
            .unwrap_or(Path::new("/"))
            .display()
            .to_string();
        let mut extract = base("tar");
        extract.insert(2, "--interactive".into());
        extract.extend([
            helper.into(),
            "-x".into(),
            "-f".into(),
            "-".into(),
            "-C".into(),
            parent,
        ]);
        runner
            .run(&Cmd::new("docker", extract).stdin(&dir.join(file)))
            .map_err(|e| format!("filling the volume {name}: {e}"))?;
        tracing::info!(volume = %name, module = %module, "a volume made from the backup");
        n += 1;
    }
    Ok(n)
}
