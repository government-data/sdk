//! `qd config init|apply|status` (decision 0024, point 4): `qd` hands the
//! request to the agent's configuration steps and shows their answer; it
//! writes no catalog itself.
//!
//! ```text
//! qd config init OWNER/REPO [--replace]
//! qd config apply ARCHIVE (--sha256 HEX | --sums SHA256SUMS) [--dry-run] [--yes]
//! qd config status [--json]
//! qd config approve|resolve|discard VERSION …   (see [`super::decide`])
//! qd config seed --server SQLHOST [...]   (see [`super::seed`])
//! ```

use std::path::Path;

use config_model::sums;

use super::state::{ConfigPhase, Current};
use super::{apply, describe, Applied, Apply, ConfigHost};
use crate::api::configuration::Answer;

/// Where the archive's SHA-256 comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checksum {
    /// `--sha256 HEX`.
    Given(String),
    /// `--sums FILE`: the archive's line in it.
    Sums(std::path::PathBuf),
}

/// `qd config apply`'s options.
#[derive(Debug, Clone)]
pub struct ApplyArgs<'a> {
    pub archive: &'a Path,
    pub checksum: Checksum,
    pub dry_run: bool,
    pub yes: bool,
    pub operator: &'a str,
}

/// The local user who runs `qd`: who `sudo` was run by, else the login.
pub fn operator() -> String {
    ["SUDO_USER", "USER", "LOGNAME"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "unknown".into())
}

/// The options after `config apply`.
pub fn parse_apply(rest: &[String]) -> Result<(String, Checksum, bool, bool), String> {
    let (mut archive, mut checksum) = (None, None);
    let (mut dry_run, mut yes) = (false, false);
    let mut args = rest.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--sha256" => {
                let v = args.next().ok_or("--sha256 needs the archive's SHA-256")?;
                checksum = Some(Checksum::Given(v.clone()));
            }
            "--sums" => {
                let v = args.next().ok_or("--sums needs the SHA256SUMS file")?;
                checksum = Some(Checksum::Sums(v.into()));
            }
            "--dry-run" => dry_run = true,
            "--yes" => yes = true,
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            other if archive.is_none() => archive = Some(other.to_string()),
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    let archive = archive.ok_or("config apply needs the release's archive")?;
    if archive.starts_with("https://") || archive.starts_with("http://") {
        return Err(
            "applying a release by its URL is not supported: download the archive \
                    and its SHA256SUMS, then apply the file"
                .into(),
        );
    }
    let checksum = checksum.ok_or("no checksum, no apply: give --sha256 HEX or --sums FILE")?;
    Ok((archive, checksum, dry_run, yes))
}

/// The SHA-256 the operator gave for `archive`.
fn given(archive: &Path, checksum: &Checksum) -> Result<String, String> {
    match checksum {
        Checksum::Given(hex) => Ok(hex.trim().to_string()),
        Checksum::Sums(file) => {
            let text =
                std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
            let name = archive
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("the archive's name is not UTF-8")?;
            sums::sum_for(&text, name).map_err(|e| e.to_string())
        }
    }
}

/// `qd config apply`: the release shown, confirmed (unless `yes`), then
/// applied; what a person reads.
pub fn run_apply(
    host: &dyn ConfigHost,
    a: &ApplyArgs<'_>,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<Vec<String>, String> {
    let bytes = std::fs::read(a.archive).map_err(|e| format!("{}: {e}", a.archive.display()))?;
    let sha256 = given(a.archive, &a.checksum)?;
    config_model::sums::check(&sha256, &config_model::sha256_hex(&bytes))
        .map_err(|e| e.to_string())?;
    let release = describe(&bytes, host)?;
    let m = &release.manifest;
    let shown = format!(
        "repository  {}\nversion     {}\ntag         {}\ncommit      {}\nsha256      {}\n\
         files       {}",
        m.repository,
        m.version,
        m.source_tag,
        m.source_commit,
        sha256,
        m.files.len()
    );
    let mut lines: Vec<String> = shown.lines().map(str::to_string).collect();
    if !a.dry_run && !a.yes && !confirm(&format!("{shown}\napply this release? [y/N] ")) {
        return Err("not applied".into());
    }
    let request = Apply {
        bytes: &bytes,
        sha256: &sha256,
        operator: a.operator,
        dry_run: a.dry_run,
        staged: false,
    };
    match apply(host, &request)? {
        Applied::Checked(answer) => lines.extend(checked(&answer)),
        Applied::Phase(c) => lines.extend(phase(&c)),
    }
    Ok(lines)
}

/// A dry run's answer.
fn checked(a: &Answer) -> Vec<String> {
    let mut out = vec![format!("dry run     {}", a.state)];
    if let Some(r) = &a.reason {
        out.push(format!("refused     {r}"));
    }
    out.extend(a.changes.iter().map(|c| format!("changes     {c}")));
    out.extend(
        a.conflicts
            .iter()
            .map(|c| format!("conflict    {}/{}", c.dataset, c.file)),
    );
    out.extend(missing(&a.missing_sources, &a.declared_sources));
    out.extend(a.campaigns.iter().map(|c| {
        format!("campaign    {c}: made as a draft once on main (unless one has its name)")
    }));
    out.extend(
        a.schedules
            .iter()
            .map(|s| format!("schedule    {s}: made once on main (unless already made)")),
    );
    out
}

/// The sources the mappings read that the installation lacks: a declared
/// one waits for an administrator's server and credentials in the explorer.
fn missing(sources: &[String], declared: &[String]) -> Vec<String> {
    sources
        .iter()
        .map(|s| {
            if declared.contains(s) {
                format!(
                    "source      {s} declared: an administrator writes its server and \
                     credentials in the explorer (its menu, \"without credentials\")"
                )
            } else {
                format!("warning     the source {s} is not on this installation yet")
            }
        })
        .collect()
}

/// Where a release stopped, as a person reads it.
pub fn phase(c: &Current) -> Vec<String> {
    // `approved` is the operator's approval (`qd config apply`); the
    // steward's is still to come, so it is not said as "approved".
    let phase = match c.phase {
        ConfigPhase::Approved => "applied, waiting for a steward",
        p => p.name(),
    };
    let mut out = vec![format!("release     {} {phase}", c.version)];
    match c.phase {
        ConfigPhase::Approved => out.push(format!(
            "waiting     a draft of the whole release waits for a steward's approval in the \
             catalog (or `sudo qd config approve {}` here); the agent goes on once it is \
             approved",
            c.version
        )),
        ConfigPhase::Done => {
            if let Some(main) = &c.main_commit {
                out.push(format!("main        {main}"));
            }
            if let Some(d) = &c.dashboards {
                out.push(format!("dashboards  {}", dashboards(d)));
            }
        }
        ConfigPhase::Staged => {
            out.push(
                "staged      loaded in stages from Settings → Entity configuration; what is \
                 loaded and what is pending is listed there"
                    .into(),
            );
            if let Some(d) = &c.dashboards {
                out.push(format!("dashboards  {}", dashboards(d)));
            }
        }
        ConfigPhase::Refused => out.push(format!("refused     {}", c.detail)),
        _ => {}
    }
    out
}

/// What the dashboards' step did, in a line.
fn dashboards(d: &super::state::Dashboards) -> String {
    use super::state::Dashboards;
    match d {
        Dashboards::Skipped => "skipped: no installed module provides dashboards".into(),
        Dashboards::Imported { module, uuids } => format!(
            "{} objects (dashboards, charts and datasets) imported into {module}",
            uuids.len()
        ),
    }
}

/// The first 12 characters of a commit or a SHA-256.
fn short(hex: &str) -> &str {
    hex.get(..12).unwrap_or(hex)
}

/// `qd config status`: the repository and the current release, from the
/// files here, as a person reads them.
pub fn status(host: &dyn ConfigHost) -> Result<Vec<String>, String> {
    let mut out = vec![format!(
        "repository  {}",
        host.repository()?
            .unwrap_or_else(|| "none (qd config init OWNER/REPO)".into())
    )];
    let state = host.load()?;
    match &state.current {
        Some(c) => {
            out.extend(phase(c));
            out.push(format!(
                "source      {} (commit {}), archive sha256 {}",
                c.source_tag,
                short(&c.source_commit),
                short(&c.sha256)
            ));
            out.push(format!("applied by  {}", c.operator));
        }
        None => out.push("release     none applied".into()),
    }
    match host.overview() {
        Ok(o) => out.extend(super::decide::pending_lines(&o)),
        Err(e) => out.push(format!("pending     not known: {e}")),
    }
    if !state.received.is_empty() {
        out.push(format!(
            "received    {} release(s): {}",
            state.received.len(),
            state
                .received
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(out)
}

/// `qd config status --json`: the same, whole, as one JSON object
/// (`repository`, `current`, `received`, `pending`: the catalog's releases
/// waiting for approval, or `pending_error`).
pub fn status_json(host: &dyn ConfigHost) -> Result<Vec<String>, String> {
    let state = host.load()?;
    let mut v = serde_json::json!({
        "repository": host.repository()?,
        "current": state.current,
        "received": state.received,
    });
    match host.overview() {
        Ok(o) => {
            let pending: Vec<_> = o
                .releases
                .iter()
                .filter(|r| r.state == "pending_approval")
                .collect();
            v["pending"] = serde_json::json!(pending);
        }
        Err(e) => v["pending_error"] = serde_json::json!(e),
    }
    Ok(vec![
        serde_json::to_string_pretty(&v).map_err(|e| format!("config status: {e}"))?
    ])
}

/// `qd config init|apply|status`, on this installation's files and its
/// `updater/v1` (`agent.toml`'s); what a person reads.
pub fn command(
    paths: &crate::paths::Paths,
    rest: &[String],
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<Vec<String>, String> {
    if let [action, more @ ..] = rest {
        if action == "init" {
            return command_with(paths, None, rest, confirm);
        }
        if action == "seed" {
            return super::seed::run(paths, more, confirm);
        }
    }
    let api = crate::update::client(paths)?;
    command_with(paths, Some(&api), rest, confirm)
}

/// [`command`] with `api` (`init` needs none). `round` takes an open
/// release on, as the service's round does (for the development platform,
/// where no service runs).
pub fn command_with(
    paths: &crate::paths::Paths,
    api: Option<&crate::api::UpdaterApi>,
    rest: &[String],
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<Vec<String>, String> {
    use super::files::{with_api, ConfigFiles};
    let api = || api.ok_or_else(|| "config needs government-data's API".to_string());
    match rest {
        [action, repository] if action == "init" => {
            init(&ConfigFiles::new(paths), repository, false)
        }
        [action, repository, flag] if action == "init" && flag == "--replace" => {
            init(&ConfigFiles::new(paths), repository, true)
        }
        [action, more @ ..] if action == "apply" => {
            let (archive, checksum, dry_run, yes) = parse_apply(more)?;
            let operator = operator();
            let args = ApplyArgs {
                archive: Path::new(&archive),
                checksum,
                dry_run,
                yes,
                operator: &operator,
            };
            with_api(paths, api()?, |host| run_apply(host, &args, confirm))
        }
        [action, more @ ..] if matches!(action.as_str(), "approve" | "resolve" | "discard") => {
            let decision = super::decide::parse(action, more)?;
            let operator = operator();
            let at = crate::compose::DockerCompose::new(paths)
                .catalog_module()?
                .ok_or("no installed module takes the configuration (the catalog's module)")?;
            let host = super::decide::CatalogDecisions {
                api: api()?,
                at,
                files: ConfigFiles::new(paths),
            };
            super::decide::run(&host, &decision, &operator, confirm)
        }
        [action] if action == "status" => with_api(paths, api()?, status),
        [action, flag] if action == "status" && flag == "--json" => {
            with_api(paths, api()?, status_json)
        }
        [action] if action == "round" => with_api(paths, api()?, |host| {
            Ok(match super::round(host)? {
                Some(c) => phase(&c),
                None => vec!["release     nothing to take on".into()],
            })
        }),
        _ => Err(
            "config needs init OWNER/REPO [--replace], apply ARCHIVE (--sha256 HEX | \
                  --sums FILE) [--dry-run] [--yes], status [--json], approve VERSION [--yes], \
                  resolve VERSION DATASET/FILE --keep release|local, discard VERSION [--yes], \
                  or seed --server SQLHOST"
                .into(),
        ),
    }
}

/// `qd config init`.
fn init(
    files: &super::files::ConfigFiles,
    repository: &str,
    replace: bool,
) -> Result<Vec<String>, String> {
    Ok(match files.init(repository, replace)? {
        Some(before) => vec![format!("repository  {repository} (was {before})")],
        None => vec![format!("repository  {repository}")],
    })
}

#[cfg(test)]
mod declared_tests {
    use super::*;

    #[test]
    fn a_missing_source_the_release_declares_says_what_is_left_to_write() {
        let a = Answer {
            state: "checked".into(),
            missing_sources: vec!["core_db".into(), "crm".into()],
            declared_sources: vec!["core_db".into()],
            ..Answer::default()
        };
        let out = checked(&a);
        assert!(
            out[1].starts_with("source      core_db declared"),
            "{out:?}"
        );
        assert!(
            out[2].contains("crm is not on this installation yet"),
            "{out:?}"
        );
    }
}
