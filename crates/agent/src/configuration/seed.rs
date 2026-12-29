//! `qd config seed` (quality decision 0110): the applied configuration
//! release's seed sown on the master, with nothing declared but what the
//! agent cannot know: the SQL Server to sow into.
//!
//! ```text
//! sudo qd config seed --server SQLHOST [--port N] [--sql-user sa]
//!     [--reader qd_reader] [--source-host HOST] [--until NNNN]
//!     [--undo [--to NNNN]] [--rebuild] [--dry-run] [--yes]
//!     [--credentials-file FILE]
//! ```
//!
//! The agent knows the rest: the release applied (its archive, kept and
//! verified by `qd config apply`, with the release's version and the source
//! it declares), the platform (its own API, with its certificate: no
//! account, no password of the platform). It asks only the SQL login's
//! password and, sowing, the reader's (made if missing), unechoed, or
//! reads them from `--credentials-file` (`sql_password=`,
//! `reader_password=`, mode 0600).
//!
//! It runs the config kit's image ([`crate::config_kit`]) with `docker run
//! --rm -i` on the host's network (the SQL Server as the master reaches
//! it), the archive and its `SHA256SUMS` mounted read only, the kit's
//! `gd-config seed --agent --release … --sums …`; the kit's platform calls
//! come over its standard output and the agent makes them
//! ([`super::seed_link`]). The container's output is never logged (Docker's
//! logging off, `qd.logs=off`): its calls carry the reader's password.

use std::io::{BufReader, IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use super::seed_link::{serve, with_query, SeedCalls, Served};
use super::state::{ConfigPhase, ConfigState, Current};
use crate::api::{ModuleAt, UpdaterApi};

/// Where quality serves the seed's calls, on its internal route.
pub const SEED_PATH: &str = "/updater/v1/seed";

/// `qd config seed`'s options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedArgs {
    pub server: String,
    pub port: Option<u16>,
    pub sql_user: Option<String>,
    pub reader: String,
    pub source_host: Option<String>,
    pub source: Option<String>,
    pub until: Option<u32>,
    pub undo: bool,
    pub to: Option<u32>,
    pub rebuild: bool,
    pub dry_run: bool,
    pub yes: bool,
    pub credentials_file: Option<PathBuf>,
}

const USAGE: &str = "config seed --server SQLHOST [--port N] [--sql-user LOGIN] \
                     [--reader LOGIN] [--source-host HOST] [--source NAME] [--until NNNN] \
                     [--undo [--to NNNN]] [--rebuild] [--dry-run] [--yes] \
                     [--credentials-file FILE]";

/// The options after `config seed`.
pub fn parse(rest: &[String]) -> Result<SeedArgs, String> {
    let mut a = SeedArgs {
        reader: "qd_reader".into(),
        ..SeedArgs::default()
    };
    let mut server = None;
    let mut args = rest.iter();
    while let Some(flag) = args.next() {
        let mut value = |what: &str| {
            args.next()
                .cloned()
                .filter(|v| !v.is_empty() && !v.starts_with("--"))
                .ok_or_else(|| format!("{flag} needs {what}"))
        };
        let number = |v: String, what: &str| {
            v.parse::<u32>()
                .map_err(|_| format!("{flag} needs {what}, not {v:?}"))
        };
        match flag.as_str() {
            "--server" => server = Some(value("the SQL Server's address")?),
            "--port" => {
                let v = value("a port")?;
                a.port = Some(
                    v.parse()
                        .map_err(|_| format!("--port: {v:?} is not a port"))?,
                );
            }
            "--sql-user" => a.sql_user = Some(value("the login that sows")?),
            "--reader" => a.reader = value("the read-only login")?,
            "--source-host" => a.source_host = Some(value("an address")?),
            "--source" => a.source = Some(value("a source's name")?),
            "--until" => a.until = Some(number(value("a step's number")?, "a step's number")?),
            "--to" => a.to = Some(number(value("a step's number")?, "a step's number")?),
            "--credentials-file" => a.credentials_file = Some(value("a file")?.into()),
            "--undo" => a.undo = true,
            "--rebuild" => a.rebuild = true,
            "--dry-run" => a.dry_run = true,
            "--yes" => a.yes = true,
            other => return Err(format!("unknown option {other}: {USAGE}")),
        }
    }
    a.server = server.ok_or_else(|| format!("config seed needs --server: {USAGE}"))?;
    if a.to.is_some() && !a.undo {
        return Err("--to goes with --undo".into());
    }
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
    };
    for (what, v) in [
        ("--server", Some(&a.server)),
        ("--source-host", a.source_host.as_ref()),
    ] {
        if v.is_some_and(|v| !plain(v)) {
            return Err(format!("{what}: an address (name or IP), nothing else"));
        }
    }
    for (what, v) in [
        ("--reader", Some(&a.reader)),
        ("--sql-user", a.sql_user.as_ref()),
        ("--source", a.source.as_ref()),
    ] {
        if v.is_some_and(|v| !v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
            return Err(format!("{what}: letters, digits and '_' only"));
        }
    }
    Ok(a)
}

/// The release on `main` the seed comes from: the current one, once it
/// is applied.
pub fn applied(state: &ConfigState) -> Result<&Current, String> {
    let c = state.current.as_ref().ok_or(
        "no configuration release applied yet: `qd config apply` it first; the seed comes \
         from it",
    )?;
    match c.phase {
        ConfigPhase::Done | ConfigPhase::Dashboards | ConfigPhase::Staged => Ok(c),
        ConfigPhase::Approved => Err(format!(
            "configuration {} waits for a steward's approval: seed once it is applied \
             (qd config status)",
            c.version
        )),
        other => Err(format!(
            "configuration {} is {}: seed from an applied release (qd config status)",
            c.version,
            other.name()
        )),
    }
}

/// The kit's arguments after the image.
pub fn kit_args(a: &SeedArgs, archive: &str) -> Vec<String> {
    let mut out: Vec<String> = [
        "seed",
        "--agent",
        "--release",
        &format!("/release/{archive}"),
        "--sums",
        "/release/SHA256SUMS",
        "--server",
        &a.server,
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    let options = [
        ("--port", a.port.map(|p| p.to_string())),
        ("--sql-user", a.sql_user.clone()),
        ("--source-host", a.source_host.clone()),
        ("--source", a.source.clone()),
        ("--until", a.until.map(|n| n.to_string())),
        ("--reader", (!a.undo).then(|| a.reader.clone())),
    ];
    for (flag, v) in options {
        if let Some(v) = v {
            out.extend([flag.to_string(), v]);
        }
    }
    if a.undo {
        out.push("--undo".into());
        if let Some(to) = a.to {
            out.extend(["--to".to_string(), to.to_string()]);
        }
    }
    for (on, flag) in [
        (a.rebuild, "--rebuild"),
        (a.dry_run, "--dry-run"),
        (a.yes, "--yes"),
    ] {
        if on {
            out.push(flag.into());
        }
    }
    out
}

/// The `docker run` before the image: removed at its end, on the host's
/// network, read only, no capability, its output never logged.
pub fn docker_args(dir: &Path) -> Vec<String> {
    [
        "run",
        "--rm",
        "-i",
        "--network",
        "host",
        "--read-only",
        "--tmpfs",
        "/tmp:rw,nosuid,nodev,noexec,size=64m",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--log-driver",
        "none",
        "--label",
        "qd.logs=off",
        "-v",
        &format!("{}:/release:ro", dir.display()),
    ]
    .iter()
    .map(ToString::to_string)
    .collect()
}

/// The passwords: from `--credentials-file`, else asked unechoed.
pub fn secrets(
    a: &SeedArgs,
    ask: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<Value, String> {
    let mut found = serde_json::Map::new();
    if let Some(file) = &a.credentials_file {
        let meta = std::fs::metadata(file).map_err(|e| format!("{}: {e}", file.display()))?;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(format!(
                "{} may be read by others: chmod 600 it",
                file.display()
            ));
        }
        let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        for line in text.lines() {
            if line.trim_start().starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                found.insert(k.trim().to_string(), Value::String(v.trim().to_string()));
            }
        }
    }
    let user = a.sql_user.as_deref().unwrap_or("sa");
    let mut asks = vec![("sql_password", format!("SQL Server password of {user}"))];
    if !a.undo {
        asks.push((
            "reader_password",
            format!("password of {} (made if missing)", a.reader),
        ));
    }
    for (key, prompt) in asks {
        if found
            .get(key)
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            found.insert(key.into(), Value::String(ask(&prompt)?));
        }
    }
    found.retain(|k, _| matches!(k.as_str(), "sql_password" | "reader_password"));
    Ok(json!({ "secrets": found }))
}

/// The seed's calls on the catalog's module.
struct ModuleCalls<'a> {
    api: &'a UpdaterApi,
    at: ModuleAt,
}

impl SeedCalls for ModuleCalls<'_> {
    fn call(
        &self,
        method: &str,
        path: &str,
        query: &[(String, String)],
        body: Option<&Value>,
    ) -> Result<(u16, Value), String> {
        self.api
            .module_answer(&self.at, method, &with_query(path, query), body)
    }
}

/// A folder of the archive and its `SHA256SUMS` for the container, removed
/// when dropped. It is made under the agent's own state (`base`), not the
/// temporary folder: the agent's service has a private `/tmp`
/// (`PrivateTmp=yes`), which the Docker daemon, outside it, would mount as
/// an empty folder.
struct Mounted(PathBuf);

impl Drop for Mounted {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mount(base: &Path, c: &Current, bytes: &[u8]) -> Result<(Mounted, String), String> {
    let name = format!("configuration-{}.tar.gz", c.version);
    std::fs::create_dir_all(base).map_err(|e| format!("{}: {e}", base.display()))?;
    let dir = base.join(format!(
        "qd-config-seed-{}-{}",
        std::process::id(),
        &c.sha256[..12.min(c.sha256.len())]
    ));
    std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mounted = Mounted(dir.clone());
    let put = |file: &str, body: &[u8]| {
        let p = dir.join(file);
        std::fs::write(&p, body)
            .and_then(|()| std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)))
            .map_err(|e| format!("{}: {e}", p.display()))
    };
    put(&name, bytes)?;
    put(
        "SHA256SUMS",
        config_model::sums::line(&name, &c.sha256).as_bytes(),
    )?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok((mounted, name))
}

/// The config kit's image on this machine, pulled from the origin when
/// it is not.
fn ensure_image(
    paths: &crate::paths::Paths,
    config: &crate::config::Config,
    image: &str,
) -> Result<(), String> {
    let here = Command::new("docker")
        .args(["image", "inspect", "--format", "{{.Id}}", image])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("docker: {e}"))?;
    if here.success() {
        return Ok(());
    }
    eprintln!("seed: pulling the config kit's image");
    crate::aws::cloud::OriginCloud::from_config(config, paths)?
        .pull_tool(image)
        .map_err(|e| format!("the config kit's image {image}: {e}"))
}

/// `qd config seed`: the kit run, its calls served; what a person reads
/// came on the kit's standard error, straight to this terminal.
pub fn run(
    paths: &crate::paths::Paths,
    rest: &[String],
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<Vec<String>, String> {
    let a = parse(rest)?;
    let mut ask_secret = |prompt: &str| read_secret(prompt);
    let first = secrets(&a, &mut ask_secret)?;
    sow(paths, &a, &first, confirm, None)
}

/// A seed asked from Settings (core decision 0114): the passwords given
/// (never written), every question answered yes; the kit's standard error
/// kept, its last lines returned with the outcome (masked: the passwords
/// and anything that looks like a credential).
pub fn run_order(
    paths: &crate::paths::Paths,
    a: &SeedArgs,
    passwords: &[(&str, &str)],
) -> (Result<Vec<String>, String>, Vec<String>) {
    let mut found = serde_json::Map::new();
    for (k, v) in passwords {
        if matches!(*k, "sql_password" | "reader_password") && !v.is_empty() {
            found.insert((*k).to_string(), Value::String((*v).to_string()));
        }
    }
    let mut need = vec!["sql_password"];
    if !a.undo {
        need.push("reader_password");
    }
    if let Some(k) = need.iter().find(|k| !found.contains_key(**k)) {
        return (Err(format!("the seed needs {k}")), Vec::new());
    }
    let first = json!({ "secrets": found });
    let mut said = Vec::new();
    let mut yes = |_: &str| true;
    let done = sow(paths, a, &first, &mut yes, Some(&mut said));
    let secrets: Vec<&str> = passwords
        .iter()
        .map(|(_, v)| *v)
        .filter(|v| !v.is_empty())
        .collect();
    (done, masked(&said, &secrets))
}

/// The kit's lines with `secrets` and credential-looking text masked, the
/// last 200 at most, each cut at 400 characters.
pub fn masked(lines: &[String], secrets: &[&str]) -> Vec<String> {
    let start = lines.len().saturating_sub(200);
    lines[start..]
        .iter()
        .map(|l| {
            let mut l = l.clone();
            for s in secrets {
                l = l.replace(s, "[redacted]");
            }
            let l = crate::log_tail::redact(&l);
            l.chars().take(400).collect()
        })
        .collect()
}

/// The kit run with its first line (`first`, the passwords) given; its
/// standard error to this terminal, or into `said`.
fn sow(
    paths: &crate::paths::Paths,
    a: &SeedArgs,
    first: &Value,
    confirm: &mut dyn FnMut(&str) -> bool,
    said: Option<&mut Vec<String>>,
) -> Result<Vec<String>, String> {
    let files = super::files::ConfigFiles::new(paths);
    let state = ConfigState::load(&files.state_file())?;
    let current = applied(&state)?.clone();
    let bytes = KeptOnly(&files).read(&current.version, &current.sha256)?;
    if config_model::sha256_hex(&bytes) != current.sha256 {
        return Err(format!(
            "the kept archive of configuration {} is not the one applied: apply it again",
            current.version
        ));
    }
    let config = crate::config::Config::load(&paths.config_file())?;
    let api = crate::update::client(paths)?;
    let module = crate::compose::DockerCompose::new(paths)
        .catalog_module()?
        .ok_or("no installed module consumes the configuration's catalog")?
        .module;
    let image = crate::config_kit::image(&config)?;
    ensure_image(paths, &config, &image)?;
    let (mounted, archive) = mount(&files.seed_dir(), &current, &bytes)?;
    tracing::info!(version = %current.version, server = %a.server, "config seed: started");
    let mut child = Command::new("docker")
        .args(docker_args(&mounted.0))
        .arg(&image)
        .args(kit_args(a, &archive))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if said.is_some() {
            Stdio::piped()
        } else {
            Stdio::inherit()
        })
        .spawn()
        .map_err(|e| format!("docker run: {e}"))?;
    let reader = child.stderr.take().map(|err| {
        std::thread::spawn(move || {
            use std::io::BufRead;
            let mut lines = Vec::new();
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                lines.push(line);
                if lines.len() > 400 {
                    lines.drain(..200);
                }
            }
            lines
        })
    });
    let mut to_kit = child.stdin.take().ok_or("the kit's input")?;
    let from_kit = child.stdout.take().ok_or("the kit's output")?;
    let mut line = first.to_string();
    line.push('\n');
    let served = to_kit
        .write_all(line.as_bytes())
        .map_err(|e| format!("the config kit's input: {e}"))
        .and_then(|()| {
            let calls = ModuleCalls {
                api: &api,
                at: ModuleAt {
                    module,
                    path: SEED_PATH.into(),
                },
            };
            let mut ask = |q: &str| confirm(&format!("{q} [y/N] "));
            serve(&mut BufReader::new(from_kit), &mut to_kit, &calls, &mut ask)
        });
    drop(to_kit);
    let status = child.wait().map_err(|e| format!("docker run: {e}"))?;
    if let (Some(said), Some(reader)) = (said, reader) {
        *said = reader.join().unwrap_or_default();
    }
    let Served { calls, refused } = served?;
    tracing::info!(version = %current.version, calls, refused, ok = status.success(),
                   "config seed: ended");
    if !status.success() {
        return Err(format!(
            "the seed stopped (configuration {}): what it said is above",
            current.version
        ));
    }
    Ok(vec![ended(a, &current.version, calls)])
}

/// The last line: what the run did, by its options (a dry run changed
/// nothing, an undo sowed nothing).
fn ended(a: &SeedArgs, version: &str, calls: usize) -> String {
    let did = match (a.dry_run, a.undo) {
        (true, _) => "checked, nothing changed",
        (false, true) => "undone",
        (false, false) => "sown",
    };
    format!("seed        configuration {version} {did} ({calls} platform call(s))")
}

/// The kept archive, read through the host's files alone.
struct KeptOnly<'a>(&'a super::files::ConfigFiles);

impl KeptOnly<'_> {
    fn read(&self, version: &str, sha256: &str) -> Result<Vec<u8>, String> {
        let p = self.0.package(version, sha256);
        std::fs::read(&p).map_err(|e| format!("the applied archive {}: {e}", p.display()))
    }
}

/// One line of the terminal, unechoed.
fn read_secret(prompt: &str) -> Result<String, String> {
    use std::io::BufRead;
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return Err(format!(
            "{prompt}: no terminal to ask it on: give it in --credentials-file"
        ));
    }
    eprint!("{prompt}: ");
    let _ = std::io::stderr().flush();
    let _ = Command::new("stty").arg("-echo").status();
    let mut line = String::new();
    let read = stdin.lock().read_line(&mut line);
    let _ = Command::new("stty").arg("echo").status();
    eprintln!();
    read.map_err(|e| format!("standard input: {e}"))?;
    let line = line.trim_end_matches(['\n', '\r']).to_string();
    if line.is_empty() {
        return Err(format!("{prompt}: nothing given"));
    }
    Ok(line)
}

#[cfg(test)]
#[path = "seed_tests.rs"]
mod tests;
