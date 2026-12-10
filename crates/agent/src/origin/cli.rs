//! `qd origin show|check|set|revert` (decision 0032): the release origin
//! for a person on the master. `set` and `revert` change agent.toml and
//! are refused while the service runs (its lock); `check` changes nothing.
//! No ARN is printed.

use index_model::Origin;

use super::probe::{AwsProber, Probed};
use super::{current, describe, revert, switch, OriginFiles, Prober, BY_HAND};
use crate::paths::Paths;

/// The options `check` and `set` take: each omitted keeps the current
/// origin's value.
const OPTIONS: &[&str] = &[
    "region",
    "bucket",
    "trust-anchor-arn",
    "profile-arn",
    "role-arn",
    "index-key",
];

/// Run `rest` (after `origin`); the lines to print.
pub fn run(paths: &Paths, rest: &[String]) -> Result<String, String> {
    let (action, args) = rest
        .split_first()
        .ok_or("origin needs show, check, set or revert")?;
    match action.as_str() {
        "show" if args.is_empty() => show(paths),
        "check" => {
            let target = target(paths, args)?;
            let p = prober(paths).probe(&target)?;
            Ok(format!(
                "origin    {}\n{}check     PASS: nothing changed\n",
                describe(&target),
                probed_lines(&p)
            ))
        }
        "set" => {
            let _lock = crate::service::lock(paths).map_err(|e| {
                format!("{e}: stop the service first (systemctl stop quality-data-agent)")
            })?;
            let target = target(paths, args)?;
            let prober = prober(paths);
            let p = prober.probe(&target)?;
            let moved = switch(paths, &target, BY_HAND)?;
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
                "kept      the previous origin in /etc/quality-data/origin/previous/ \
                 (`qd origin revert` goes back)\nnext      start the service \
                 (systemctl start quality-data-agent)\n",
            );
            Ok(out)
        }
        "revert" if args.is_empty() => {
            let _lock = crate::service::lock(paths).map_err(|e| {
                format!("{e}: stop the service first (systemctl stop quality-data-agent)")
            })?;
            let moved = revert(paths)?;
            Ok(format!(
                "origin    {} (back from {})\nnext      start the service \
                 (systemctl start quality-data-agent)\n",
                describe(&moved.to),
                describe(&moved.from)
            ))
        }
        other => Err(format!(
            "unknown origin action {other:?} (show, check, set or revert)"
        )),
    }
}

fn prober(paths: &Paths) -> AwsProber {
    AwsProber {
        paths: paths.clone(),
    }
}

fn probed_lines(p: &Probed) -> String {
    let mut out = format!(
        "index     sequence {}, {} versions, signature verified\nregistry  {} (temporary credential received)\nreport    {}\n",
        p.sequence, p.versions, p.registry, p.report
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
/// replacing its value (`--index-key FILE`, a PEM, replaces the key).
pub(super) fn target(paths: &Paths, args: &[String]) -> Result<Origin, String> {
    let (_, current) = current(paths)?;
    if args == ["--announced"] {
        let state = OriginFiles::new(paths).load()?;
        return state
            .announced
            .or(state.failed.map(|f| f.target))
            .ok_or_else(|| "the index announces no move of the release origin".to_string());
    }
    parse_target(current, args, |file| {
        std::fs::read_to_string(file).map_err(|e| format!("--index-key {file}: {e}"))
    })
}

/// [`target`]'s options over `current`; `read` reads the key's file.
pub fn parse_target(
    current: Origin,
    args: &[String],
    read: impl Fn(&str) -> Result<String, String>,
) -> Result<Origin, String> {
    let mut o = current;
    o.index_key = None;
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
        match name {
            "region" => o.region = value,
            "bucket" => o.bucket = value,
            "trust-anchor-arn" => o.trust_anchor_arn = value,
            "profile-arn" => o.profile_arn = value,
            "role-arn" => o.role_arn = value,
            _ => o.index_key = Some(read(&value)?),
        }
    }
    o.validate()?;
    Ok(o)
}
