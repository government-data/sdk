//! `qd origin show|check|set|revert` (decisions 0032 and 0033): the
//! release origin for a person on the master. `set` and `revert` change
//! agent.toml and are refused while the service runs (its lock); `check`
//! changes nothing. No ARN, password or access key is printed.

use std::path::PathBuf;

use index_model::{ReleaseOrigin, RolesAnywhere, AUTH_ROLES_ANYWHERE};

use super::probe::{OriginProber, Probed};
use super::{current, describe, revert, switch_given, Given, OriginFiles, Prober, BY_HAND};
use crate::paths::Paths;
use crate::source::secrets::Secrets;

/// The options `check` and `set` take: each omitted keeps the current
/// origin's value (but see [`parse_target`]).
const OPTIONS: &[&str] = &[
    "url",
    "auth",
    "registry",
    "registry-auth",
    "registry-username",
    "region",
    "endpoint",
    "bucket",
    "trust-anchor-arn",
    "profile-arn",
    "role-arn",
    "index-key",
    "ca-file",
    "access-key-file",
    "registry-password-file",
];

/// Run `rest` (after `origin`); the lines to print.
pub fn run(paths: &Paths, rest: &[String]) -> Result<String, String> {
    let (action, args) = rest
        .split_first()
        .ok_or("origin needs show, check, set or revert")?;
    match action.as_str() {
        "show" if args.is_empty() => show(paths),
        "check" => {
            let (target, given) = target(paths, args)?;
            let p = prober(paths, given).probe(&target)?;
            Ok(format!(
                "origin    {}\n{}check     PASS: nothing changed\n",
                describe(&target),
                probed_lines(&p)
            ))
        }
        "set" => {
            let _lock = crate::service::lock(paths).map_err(|e| {
                format!("{e}: stop the service first (systemctl stop government-data-agent)")
            })?;
            super::refuse_during_update(paths)?;
            let (target, given) = target(paths, args)?;
            let prober = prober(paths, given.clone());
            let p = prober.probe(&target)?;
            let moved = switch_given(paths, &target, BY_HAND, &given)?;
            let mut out = format!(
                "origin    {} (was {})\n{}",
                describe(&moved.to),
                describe(&moved.from),
                probed_lines(&p)
            );
            match prober.pull_tools(&p) {
                Ok(()) => out.push_str(&format!("helper    {} pulled\n", p.helper_image)),
                Err(e) => {
                    out.push_str(&format!("warning   the helper image was not pulled: {e}\n"))
                }
            }
            out.push_str(
                "kept      the previous origin in /etc/government-data/origin/previous/ \
                 (`qd origin revert` goes back)\nnext      start the service \
                 (systemctl start government-data-agent)\n",
            );
            Ok(out)
        }
        "revert" if args.is_empty() => {
            let _lock = crate::service::lock(paths).map_err(|e| {
                format!("{e}: stop the service first (systemctl stop government-data-agent)")
            })?;
            super::refuse_during_update(paths)?;
            let moved = revert(paths)?;
            Ok(format!(
                "origin    {} (back from {})\nnext      start the service \
                 (systemctl start government-data-agent)\n",
                describe(&moved.to),
                describe(&moved.from)
            ))
        }
        other => Err(format!(
            "unknown origin action {other:?} (show, check, set or revert)"
        )),
    }
}

fn prober(paths: &Paths, given: Given) -> OriginProber {
    OriginProber {
        paths: paths.clone(),
        given,
    }
}

fn probed_lines(p: &Probed) -> String {
    let login = match (p.registry_kind, &p.auth.login) {
        ("ecr", _) => "temporary credential received",
        (_, Some(_)) => "user and password",
        ("mtls", _) => "the enrolment certificate is presented",
        _ => "anonymous",
    };
    let mut out = format!(
        "index     sequence {}, {} versions, signature verified\nregistry  {} ({login})\nreport    {}\n",
        p.sequence,
        p.versions,
        p.registry,
        p.report
            .as_deref()
            .unwrap_or("none: the new origin is read-only")
    );
    if !p.lists_installed {
        out.push_str(
            "warning   the new origin's index does not list the installed version: \
             a module added before the next update would not find its package\n",
        );
    }
    out
}

/// `show`: the origin in use, the last move, the one announced, the one
/// that failed, and the copy kept to go back to.
pub fn show(paths: &Paths) -> Result<String, String> {
    let (_, current) = current(paths)?;
    let files = OriginFiles::new(paths);
    let state = files.load()?;
    let mut out = format!("origin    {}\n", describe(&current));
    if let Some(m) = &state.moved {
        out.push_str(&format!(
            "moved     {} at {}, from {}\n",
            m.how,
            m.at,
            describe(&m.from)
        ));
    }
    if let Some(a) = &state.announced {
        out.push_str(&format!(
            "announced {} ({}{}){}\n",
            describe(a),
            a.fingerprint(),
            if state.declined.contains(&a.fingerprint()) {
                ", declined"
            } else {
                ""
            },
            if a.note.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", a.note.trim())
            }
        ));
    }
    if let Some(f) = &state.failed {
        out.push_str(&format!(
            "failed    at {}, to {}: {}\n",
            f.at,
            describe(&f.target),
            f.reason
        ));
    }
    if !state.declined.is_empty() {
        out.push_str(&format!(
            "declined  {} announced move(s) gone back from (`qd origin set --announced` takes one)\n",
            state.declined.len()
        ));
    }
    if files.previous_dir().join("agent.toml").exists() {
        out.push_str("previous  kept (`qd origin revert` goes back to it)\n");
    }
    Ok(out)
}

/// The origin `args` name: `--announced` (the move the index announces,
/// even one declined), or the current one with each option given
/// replacing its value (`--index-key FILE`, a PEM, replaces the key), and
/// what the person gave besides (secrets' files, a CA file).
pub(super) fn target(paths: &Paths, args: &[String]) -> Result<(ReleaseOrigin, Given), String> {
    let (_, current) = current(paths)?;
    if args == ["--announced"] {
        let state = OriginFiles::new(paths).load()?;
        let o = state
            .announced
            .or(state.failed.map(|f| f.target))
            .ok_or_else(|| "the index announces no move of the release origin".to_string())?;
        return Ok((o, Given::default()));
    }
    parse_target(current, args, |file| {
        std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))
    })
}

/// [`target`]'s options over `current`; `read` reads a file's text. Beyond
/// "each option replaces its value": `--auth` other than roles-anywhere
/// drops the Roles Anywhere ARNs; an `https://` URL drops the region and
/// the endpoint; `--registry` without `--registry-auth` is anonymous
/// (`--registry ecr` is the account's ECR again); `--bucket` replaces the
/// bucket of an `s3://` URL.
pub fn parse_target(
    current: ReleaseOrigin,
    args: &[String],
    read: impl Fn(&str) -> Result<String, String>,
) -> Result<(ReleaseOrigin, Given), String> {
    let mut o = current;
    o.index_key = None;
    o.at.clear();
    o.note.clear();
    let mut given = Given::default();
    let mut values = std::collections::BTreeMap::new();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let name = flag
            .strip_prefix("--")
            .filter(|n| OPTIONS.contains(n))
            .ok_or_else(|| format!("unexpected argument {flag:?}"))?;
        let value = it
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?
            .clone();
        if values.insert(name, value).is_some() {
            return Err(format!("{flag} is given twice"));
        }
    }
    let v = |k: &str| values.get(k).cloned();
    if let Some(url) = v("url") {
        if url.starts_with("https://") {
            o.region = None;
            o.endpoint = None;
        }
        o.url = url;
    }
    if let Some(bucket) = v("bucket") {
        let rest = o
            .url
            .strip_prefix("s3://")
            .ok_or("--bucket is for an s3:// origin: give --url")?;
        let prefix = rest.split_once('/').map(|(_, p)| format!("/{p}"));
        o.url = format!("s3://{bucket}{}", prefix.unwrap_or_default());
    }
    if let Some(auth) = v("auth") {
        if auth != AUTH_ROLES_ANYWHERE {
            o.roles_anywhere = None;
        }
        o.auth = auth;
    }
    let arns = ["trust-anchor-arn", "profile-arn", "role-arn"];
    if arns.iter().any(|k| values.contains_key(k)) {
        let mut ra = o.roles_anywhere.clone().unwrap_or(RolesAnywhere {
            trust_anchor_arn: String::new(),
            profile_arn: String::new(),
            role_arn: String::new(),
        });
        if let Some(x) = v("trust-anchor-arn") {
            ra.trust_anchor_arn = x;
        }
        if let Some(x) = v("profile-arn") {
            ra.profile_arn = x;
        }
        if let Some(x) = v("role-arn") {
            ra.role_arn = x;
        }
        o.roles_anywhere = Some(ra);
    }
    if let Some(r) = v("region") {
        o.region = (!r.is_empty()).then_some(r);
    }
    if let Some(e) = v("endpoint") {
        o.endpoint = (!e.is_empty() && e != "none").then_some(e);
    }
    if let Some(r) = v("registry") {
        o.registry = if r == "ecr" { String::new() } else { r };
        o.registry_auth.clear();
        o.registry_username.clear();
    }
    if let Some(k) = v("registry-auth") {
        o.registry_auth = k;
    }
    if let Some(u) = v("registry-username") {
        o.registry_username = u;
    }
    if let Some(file) = v("index-key") {
        o.index_key = Some(read(&file)?);
    }
    if let Some(ca) = v("ca-file") {
        given.ca_file = Some((ca != "none").then(|| PathBuf::from(ca)));
    }
    if let Some(file) = v("access-key-file") {
        given.secrets = given
            .secrets
            .over(Secrets::read(Some(std::path::Path::new(&file)), None)?);
        if given.secrets.access_key.is_none() {
            return Err(format!("--access-key-file {file}: no access key in it"));
        }
    }
    if let Some(file) = v("registry-password-file") {
        let s = Secrets::read(None, Some(std::path::Path::new(&file)))?;
        if s.registry_password.is_none() {
            return Err(format!("--registry-password-file {file}: empty or missing"));
        }
        given.secrets = given.secrets.over(s);
    }
    o.validate()?;
    Ok((o, given))
}
