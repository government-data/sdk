//! `qd config approve|resolve|discard`: a configuration release's draft
//! decided on the master by the agent, with its machine certificate, as a
//! steward decides it in the catalog's web (the catalog's module keeps the
//! same checks: `not_pending`, `conflicts_open`, `stale`, `uncompiled`, …).
//! It lets an operator try configuration versions without a person's
//! session.
//!
//! ```text
//! qd config approve VERSION [--yes]
//! qd config resolve VERSION DATASET/FILE --keep release|local
//! qd config discard VERSION [--yes]
//! ```
//!
//! Each ends in one line saying what happened; a refusal is an error
//! (exit 1) that says why and what to do.

use serde_json::{json, Value};

use crate::api::configuration::{Listed, Overview};

/// What the decisions need: the catalog module's listing and calls.
pub trait Decisions {
    fn overview(&self) -> Result<Overview, String>;
    /// `method` on the configuration's path + `rest`, with `body`: the
    /// answer's status and JSON; `Err` when the module did not answer.
    fn send(&self, method: &str, rest: &str, body: &Value) -> Result<(u16, Value), String>;
    /// Whether this agent's own state waits for `version`'s approval.
    fn waiting(&self, version: &str) -> Result<bool, String>;
}

const PENDING: &str = "pending_approval";

/// What `--keep` chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    /// The release's file.
    Release,
    /// This installation's file (`main`).
    Local,
}

impl Keep {
    fn choice(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Local => "local",
        }
    }
    fn said(self) -> &'static str {
        match self {
            Self::Release => "kept the release's file",
            Self::Local => "kept this installation's file",
        }
    }
}

/// A parsed `qd config approve|resolve|discard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Approve {
        version: String,
        yes: bool,
    },
    Resolve {
        version: String,
        dataset: String,
        file: String,
        keep: Keep,
    },
    Discard {
        version: String,
        yes: bool,
    },
}

const USAGE: &str = "config approve VERSION [--yes], config resolve VERSION DATASET/FILE \
                     --keep release|local, or config discard VERSION [--yes]";

/// The options after `config approve|resolve|discard`.
pub fn parse(action: &str, rest: &[String]) -> Result<Decision, String> {
    let (mut words, mut yes, mut keep) = (Vec::new(), false, None);
    let mut args = rest.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--yes" if action != "resolve" => yes = true,
            "--keep" if action == "resolve" => {
                keep = Some(match args.next().map(String::as_str) {
                    Some("release") => Keep::Release,
                    Some("local") => Keep::Local,
                    _ => return Err("--keep takes release or local".into()),
                })
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown option {other}; {USAGE}"))
            }
            other => words.push(other.to_string()),
        }
    }
    match (action, words.as_slice()) {
        ("approve", [version]) => Ok(Decision::Approve {
            version: version.clone(),
            yes,
        }),
        ("discard", [version]) => Ok(Decision::Discard {
            version: version.clone(),
            yes,
        }),
        ("resolve", [version, path]) => {
            let Some((dataset, file)) = path
                .split_once('/')
                .filter(|(d, f)| !d.is_empty() && !f.is_empty() && !f.contains('/'))
            else {
                return Err(format!(
                    "{path:?} is not DATASET/FILE (as `qd config status` lists the conflicts)"
                ));
            };
            let keep = keep.ok_or("resolve needs --keep release|local")?;
            Ok(Decision::Resolve {
                version: version.clone(),
                dataset: dataset.into(),
                file: file.into(),
                keep,
            })
        }
        _ => Err(format!("config needs {USAGE}")),
    }
}

/// Runs `d`; the lines a person reads.
pub fn run(
    host: &dyn Decisions,
    d: &Decision,
    operator: &str,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<Vec<String>, String> {
    let body = |more: Value| {
        let mut b = json!({ "operator": operator });
        if let (Some(b), Value::Object(m)) = (b.as_object_mut(), more) {
            b.extend(m);
        }
        b
    };
    match d {
        Decision::Approve { version, yes } => {
            let r = pending(host, version)?;
            let shown = shown(&r);
            if !crate::api::configuration::open(&r.conflicts).is_empty() {
                return Err(open_conflicts(&r));
            }
            if !yes
                && !confirm(&format!(
                    "{}\napprove it onto main? [y/N] ",
                    shown.join("\n")
                ))
            {
                return Err(format!("release {version} not approved"));
            }
            let rest = format!("/{}/approve", enc(version));
            let (status, answer) = host.send("POST", &rest, &body(json!({})))?;
            if !(200..300).contains(&status) {
                return Err(refusal(version, status, &answer));
            }
            let mut out = vec![format!(
                "approved    {version} main {}",
                answer["commit"].as_str().unwrap_or("?")
            )];
            if host.waiting(version)? {
                out.push(
                    "next        the agent imports its dashboards at its next round \
                     (`qd config status`)"
                        .into(),
                );
            }
            Ok(out)
        }
        Decision::Resolve {
            version,
            dataset,
            file,
            keep,
        } => {
            let rest = format!("/{}/conflicts/{}/{}", enc(version), enc(dataset), enc(file));
            let choice = body(json!({ "choice": keep.choice() }));
            let (status, answer) = host.send("PUT", &rest, &choice)?;
            if !(200..300).contains(&status) {
                return Err(refusal(version, status, &answer));
            }
            let open = answer["conflicts"].as_array().map_or(0, Vec::len);
            let mut out = vec![format!(
                "resolved    {version} {dataset}/{file}: {}; {open} conflict(s) open",
                keep.said()
            )];
            if open == 0 {
                out.push(format!("next        sudo qd config approve {version}"));
            }
            Ok(out)
        }
        Decision::Discard { version, yes } => {
            let r = pending(host, version)?;
            if !yes
                && !confirm(&format!(
                    "{}\ndiscard its draft? A discarded version is not taken again \
                     (a new version is) [y/N] ",
                    shown(&r).join("\n")
                ))
            {
                return Err(format!("release {version} not discarded"));
            }
            let (status, answer) =
                host.send("DELETE", &format!("/{}", enc(version)), &body(json!({})))?;
            if !(200..300).contains(&status) {
                return Err(refusal(version, status, &answer));
            }
            Ok(vec![format!("discarded   {version}")])
        }
    }
}

/// The release `version`, if it waits for approval.
fn pending(host: &dyn Decisions, version: &str) -> Result<Listed, String> {
    let overview = host.overview()?;
    let r = overview
        .releases
        .into_iter()
        .find(|r| r.version == version)
        .ok_or_else(|| {
            format!("release {version} is not in the catalog; `qd config status` lists the pending ones")
        })?;
    if r.state != PENDING {
        return Err(format!(
            "release {version} is {}: only a release pending approval is decided",
            r.state
        ));
    }
    Ok(r)
}

/// The release as `qd` shows it before asking.
fn shown(r: &Listed) -> Vec<String> {
    let mut out = vec![format!("release     {} pending approval", r.version)];
    if !r.datasets.is_empty() {
        out.push(format!(
            "datasets    {} ({})",
            r.datasets.len(),
            r.datasets.join(", ")
        ));
    }
    let open = crate::api::configuration::open(&r.conflicts).len();
    out.push(format!("conflicts   {open}"));
    out.extend(r.conflicts.iter().map(|c| c.line(&r.version)));
    out
}

fn open_conflicts(r: &Listed) -> String {
    let open = crate::api::configuration::open(&r.conflicts);
    let mut out = format!(
        "release {} has {} open conflict(s): choose each file, then approve:",
        r.version,
        open.len()
    );
    for c in open {
        out.push_str(&format!(
            "\n  sudo qd config resolve {} {}/{} --keep release|local",
            r.version, c.dataset, c.file
        ));
    }
    out
}

/// A refusal of the catalog's module, as a person reads it.
fn refusal(version: &str, status: u16, answer: &Value) -> String {
    let code = answer["error"].as_str().unwrap_or_default();
    match (status, code) {
        (_, "not_found") => format!("release {version} is not in the catalog"),
        (_, "not_pending") => format!(
            "release {version} no longer waits for approval (`qd config status` says where it is)"
        ),
        (_, "conflicts_open") => format!(
            "release {version} has open conflicts: `qd config status` lists them; \
             `sudo qd config resolve {version} DATASET/FILE --keep release|local` chooses each"
        ),
        (_, "stale") => format!(
            "main changed while release {version} was approved: nothing was changed; run it \
             again (if it says so again, discard it and apply a new version)"
        ),
        (_, "uncompiled") => format!(
            "release {version}'s draft does not compile against main now: {}",
            answer["detail"].as_str().unwrap_or_default()
        ),
        (_, "no_conflict") => format!("that file is not an open conflict of release {version}"),
        (_, "choice") => "--keep takes release or local".into(),
        (_, "catalog_unavailable") => {
            "the catalog does not answer now; nothing was changed: try again".into()
        }
        (403, _) => "the catalog's module refused the agent's certificate".into(),
        (404 | 405, "") => "the catalog's module predates `qd config approve|resolve|discard`: \
                           update the platform, or decide with a person's account through quality's API"
            .into(),
        _ => format!("the catalog's module answered {status} {code}")
            .trim_end()
            .to_string(),
    }
}

/// A path segment: the version, a dataset and a file are plain names; any
/// other byte is percent-encoded.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// The releases waiting for approval, for `qd config status`.
pub fn pending_lines(overview: &Overview) -> Vec<String> {
    let mut out = Vec::new();
    for r in overview.releases.iter().filter(|r| r.state == PENDING) {
        out.push(format!(
            "pending     {} ({} dataset(s), {} conflict(s))",
            r.version,
            r.datasets.len(),
            crate::api::configuration::open(&r.conflicts).len()
        ));
        out.extend(r.conflicts.iter().map(|c| {
            let line = c.line(&r.version);
            let (kind, rest) = line.split_at(12);
            format!("{kind}{} {rest}", r.version)
        }));
        if crate::api::configuration::open(&r.conflicts).is_empty() {
            out.push(format!("approve     sudo qd config approve {}", r.version));
        }
    }
    out
}

/// The real [`Decisions`]: the catalog's module through the agent's API.
#[derive(Debug)]
pub struct CatalogDecisions<'a> {
    pub api: &'a crate::api::UpdaterApi,
    pub at: crate::api::ModuleAt,
    pub files: super::files::ConfigFiles,
}

impl Decisions for CatalogDecisions<'_> {
    fn overview(&self) -> Result<Overview, String> {
        self.api.configuration(&self.at)
    }
    fn send(&self, method: &str, rest: &str, body: &Value) -> Result<(u16, Value), String> {
        self.api.decide_configuration(&self.at, method, rest, body)
    }
    fn waiting(&self, version: &str) -> Result<bool, String> {
        let state = super::state::ConfigState::load(&self.files.state_file())?;
        Ok(state.current.is_some_and(|c| {
            c.version == version && c.phase == super::state::ConfigPhase::Approved
        }))
    }
}

#[cfg(test)]
#[path = "decide_tests.rs"]
mod tests;
