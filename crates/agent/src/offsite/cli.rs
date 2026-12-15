//! `qd backup …` (decision 0034): a backup now, the copies, the target and
//! the key. Every line goes to standard output; the access key and the
//! backup key are never printed, but the key by `qd backup key show`.

use std::io::{BufRead, IsTerminal};

use chrono::Utc;

use super::{
    copy, crypt::BackupKey, key_file, key_or_new, request_file, retention, store, target_file,
    State, Target,
};
use crate::paths::Paths;

/// The usage of `qd backup`.
pub const USAGE: &str =
    "qd backup [now] | status | list [--from lake|remote] | verify NAME [--from lake|remote]\n  \
    qd backup check [--from lake|remote]\n  \
    qd backup kit --out FILE|- | kit import FILE [--replace]\n  \
    qd backup remote set --bucket B [--endpoint URL] [--region R] [--prefix P]\n      \
    [--access-key-id ID] [--keep N] [--keep-days D] [--every-hours H] [--warn-after-hours H]\n  \
    qd backup remote check\n  qd backup key show | import [--replace]";

/// Run `qd backup ARGS`: the lines to print, or why it failed.
pub fn run(paths: &Paths, args: &[String]) -> Result<Vec<String>, String> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let from = |w: &str| super::Which::parse(w).map(Some);
    match a.as_slice() {
        [] | ["now"] => now(paths),
        ["status"] => status(paths),
        ["list"] => list(paths, None),
        ["list", "--from", w] => list(paths, from(w)?),
        ["verify", name] => verify(paths, name, None),
        ["verify", name, "--from", w] => verify(paths, name, from(w)?),
        ["check"] => check(paths, None),
        ["check", "--from", w] => check(paths, from(w)?),
        ["kit", "--out", out] => super::kit::export(paths, out),
        ["kit", "import", file] => super::kit::import(paths, file, false),
        ["kit", "import", file, "--replace"] => super::kit::import(paths, file, true),
        ["remote", "set", rest @ ..] => remote_set(paths, rest),
        ["remote", "check"] => check(paths, Some(super::Which::Remote)),
        ["key", "show"] => key_show(paths),
        ["key", "import"] => key_import(paths, false),
        ["key", "import", "--replace"] => key_import(paths, true),
        _ => Err(format!("usage: {USAGE}")),
    }
}

fn configured(
    paths: &Paths,
    from: Option<super::Which>,
) -> Result<(super::Which, Target, BackupKey, store::S3), String> {
    let (which, target) = super::restore_target(paths, from)?;
    let key = BackupKey::load(&key_file(paths))?;
    let s3 = store::S3::new(&target)?;
    Ok((which, target, key, s3))
}

/// A backup now, then the copies: under the agent's lock; while the
/// service holds it, asked of the service.
fn now(paths: &Paths) -> Result<Vec<String>, String> {
    let lock = match crate::service::lock(paths) {
        Ok(lock) => lock,
        Err(e) if e.contains("another agent runs") => {
            super::write_secret(&request_file(paths), Utc::now().to_rfc3339().as_bytes())?;
            return Ok(vec![
                "another agent holds the lock (the service, or another qd command): the \
                 backup is asked of the service, which takes it and copies it at its next \
                 round (within a minute while it runs); qd backup status says how it went"
                    .into(),
            ]);
        }
        Err(e) => return Err(e),
    };
    if !super::engine_at_rest(paths) {
        return Err("an update is in progress: its own backup is copied once it ends".into());
    }
    super::lake::refresh(paths);
    let dir = super::take_backup(paths)?;
    let mut lines = vec![format!("backup {} taken and checked", dir.display())];
    let targets = super::targets(paths);
    if targets.is_empty() {
        lines.push(
            "not copied off this server: no target yet (the lake's is made once a lake \
             machine is approved; or qd backup remote set)"
                .into(),
        );
    }
    let mut failed = None;
    for (which, target) in &targets {
        let (key, _) = key_or_new(paths)?;
        let mut state = State::load_for(paths, *which);
        let done = store::S3::new(target)
            .and_then(|s3| super::sync(paths, target, &key, &s3, &mut state, Utc::now()));
        state.failed = done.as_ref().err().map(|why| super::Failure {
            at: Utc::now(),
            why: why.clone(),
        });
        state.save_for(paths, *which)?;
        match done {
            Ok(l) => lines.extend(l),
            Err(e) => failed = Some(format!("the {} target: {e}", which.name())),
        }
    }
    drop(lock);
    match failed {
        Some(e) => Err(format!("{}; {e}", lines.join("; "))),
        None => Ok(lines),
    }
}

fn status(paths: &Paths) -> Result<Vec<String>, String> {
    let state = State::load(paths);
    let mut lines = Vec::new();
    let targets = super::targets(paths);
    for (which, t) in &targets {
        lines.push(format!(
            "target:   {} {} (keep {} copies, {} days; a backup every {} h)",
            which.name(),
            t.describe(),
            t.keep,
            t.keep_days,
            t.every_hours
        ));
    }
    if targets.is_empty() {
        lines.push(
            "target:   none yet (the lake's is made once a lake machine is approved; or qd \
             backup remote set)"
                .into(),
        );
    }
    match BackupKey::load(&key_file(paths)) {
        Ok(k) => lines.push(format!("key:      {}", k.id())),
        Err(_) => lines.push("key:      none".into()),
    }
    match (&state.kit, super::kit::current_fingerprint(paths)) {
        (None, _) => lines.push(
            "kit:      never written (qd backup kit --out FILE; keep it off this server)".into(),
        ),
        (Some(k), Ok(now)) if k.fingerprint == now => {
            lines.push(format!(
                "kit:      written {}",
                k.at.format("%Y-%m-%d %H:%M UTC")
            ));
        }
        (Some(k), _) => lines.push(format!(
            "kit:      written {} but outdated (the key or a target changed): write it again",
            k.at.format("%Y-%m-%d %H:%M UTC")
        )),
    }
    for name in super::local_backups(paths) {
        let copied: Vec<String> = targets
            .iter()
            .map(|(which, _)| {
                let s = State::load_for(paths, *which);
                match s.copied.get(&name) {
                    Some(t) => format!("{} {}", which.name(), t.format("%H:%M:%S")),
                    None if s.removed.contains(&name) => {
                        format!("{} removed by retention", which.name())
                    }
                    None => format!("{} not copied", which.name()),
                }
            })
            .collect();
        lines.push(format!("backup:   {name}  {}", copied.join(", ")));
    }
    if request_file(paths).exists() {
        lines.push("asked:    a backup, at the service's next round".into());
    }
    for (which, _) in &targets {
        if let Some(f) = State::load_for(paths, *which).failed {
            lines.push(format!("failed:   {} {} {}", which.name(), f.at, f.why));
        }
    }
    Ok(lines)
}

fn list(paths: &Paths, from: Option<super::Which>) -> Result<Vec<String>, String> {
    let (_, target, _, s3) = configured(paths, from)?;
    let all = retention::remotes(&s3, &target.prefix)?;
    let mut lines = vec![format!("{} at {}", all.len(), target.describe())];
    for r in all {
        lines.push(format!(
            "{}  {}  {} objects",
            r.name,
            if r.whole { "whole" } else { "NOT WHOLE" },
            r.objects.len()
        ));
    }
    Ok(lines)
}

/// The copy read back into a scratch folder, checked, removed.
fn verify(paths: &Paths, name: &str, from: Option<super::Which>) -> Result<Vec<String>, String> {
    let (_, target, key, s3) = configured(paths, from)?;
    let name = &super::remote_restore::resolve(&s3, &target.prefix, name)?;
    let scratch = paths
        .backups_dir()
        .join(format!(".verify-{name}-{}", std::process::id()));
    let kept = super::kept_keys(paths);
    let done = copy::download_any(&s3, &key, &kept, &target.prefix, name, &scratch);
    let _ = std::fs::remove_dir_all(&scratch);
    let (m, with) = done?;
    let bytes: u64 = m.files.iter().map(|f| f.size).sum();
    let mut lines = vec![format!(
        "{name}: {} files, {bytes} bytes, every part opened and every SHA-256 matched \
         (platform {}, installation {})",
        m.files.len(),
        m.platform,
        m.installation
    )];
    lines.push(match with {
        copy::OpenedWith::Current => format!("opened with this server's backup key {}", key.id()),
        copy::OpenedWith::Kept(id) => format!(
            "opened with the backup key {id} kept beside this server's ({}), not with \
             this server's {}: a restore of this copy needs that key \
             (qd backup key import --replace)",
            key_file(paths)
                .with_file_name(format!("backup.key.{id}"))
                .display(),
            key.id()
        ),
    });
    Ok(lines)
}

/// One line of standard input, unechoed when it is a terminal.
fn read_secret(prompt: &str) -> Result<String, String> {
    let stdin = std::io::stdin();
    let tty = stdin.is_terminal();
    if tty {
        eprint!("{prompt}: ");
        let _ = std::process::Command::new("stty").arg("-echo").status();
    }
    let mut line = String::new();
    let read = stdin.lock().read_line(&mut line);
    if tty {
        let _ = std::process::Command::new("stty").arg("echo").status();
        eprintln!();
    }
    read.map_err(|e| format!("standard input: {e}"))?;
    let line = line.trim().to_string();
    if line.is_empty() {
        return Err(format!("{prompt}: nothing on standard input"));
    }
    Ok(line)
}

fn remote_set(paths: &Paths, args: &[&str]) -> Result<Vec<String>, String> {
    let old = Target::load(paths)?;
    let mut flags = std::collections::BTreeMap::new();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let known = [
            "--bucket",
            "--endpoint",
            "--region",
            "--prefix",
            "--access-key-id",
            "--keep",
            "--keep-days",
            "--every-hours",
            "--warn-after-hours",
        ];
        if !known.contains(flag) {
            return Err(format!("unknown option {flag:?}\nusage: {USAGE}"));
        }
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        flags.insert(*flag, (*value).to_string());
    }
    let number = |flag: &str| -> Result<Option<u64>, String> {
        flags
            .get(flag)
            .map(|v| {
                v.parse::<u64>()
                    .map_err(|_| format!("{flag} needs a number"))
            })
            .transpose()
    };
    let mut t = match (&old, flags.get("--bucket")) {
        (Some(t), _) => t.clone(),
        (None, Some(b)) => Target::new(b, "", ""),
        (None, None) => return Err("--bucket is needed".into()),
    };
    if let Some(b) = flags.get("--bucket") {
        t.bucket = b.clone();
    }
    if let Some(e) = flags.get("--endpoint") {
        t.endpoint = (!e.is_empty()).then(|| e.clone());
    }
    if let Some(r) = flags.get("--region") {
        t.region = r.clone();
    }
    if let Some(p) = flags.get("--prefix") {
        t.prefix = p.trim_matches('/').to_string();
    }
    if let Some(n) = number("--keep")? {
        t.keep = usize::try_from(n).map_err(|_| "--keep is too big")?;
    }
    let small = |n: u64, flag: &str| u32::try_from(n).map_err(|_| format!("{flag} is too big"));
    if let Some(n) = number("--keep-days")? {
        t.keep_days = small(n, "--keep-days")?;
    }
    if let Some(n) = number("--every-hours")? {
        t.every_hours = small(n, "--every-hours")?;
    }
    if let Some(n) = number("--warn-after-hours")? {
        t.warn_after_hours = small(n, "--warn-after-hours")?;
    }
    // New credentials: the id on the command line, the secret on stdin.
    if let Some(id) = flags.get("--access-key-id") {
        t.access_key_id = id.clone();
        t.secret_access_key = read_secret("secret access key")?;
    } else if old.is_none() {
        return Err("--access-key-id is needed (its secret is read from standard input)".into());
    }
    t.check()?;
    super::write_secret(&target_file(paths), t.to_toml().as_bytes())?;
    let mut lines = vec![format!(
        "target {} written to {} (0600)",
        t.describe(),
        target_file(paths).display()
    )];
    let (key, made) = key_or_new(paths)?;
    if made {
        lines.push(format!(
            "new backup key {}: run `qd backup key show` and keep its text off this \
             server; without it no copy can be read on another server",
            key.id()
        ));
    }
    lines.extend(check(paths, Some(super::Which::Remote))?);
    Ok(lines)
}

/// The target listed, and a probe written, read and deleted.
fn check(paths: &Paths, from: Option<super::Which>) -> Result<Vec<String>, String> {
    use rand_core::RngCore;
    use store::Store;
    let (which, target, key, s3) = configured(paths, from)?;
    let all = retention::remotes(&s3, &target.prefix)?;
    let name = format!(".qd-check-{:016x}", rand_core::OsRng.next_u64());
    let object = copy::key(&target.prefix, &name);
    let probe = key.seal(&name, b"government-data off-host check");
    s3.put(&object, probe.clone())
        .map_err(|e| format!("writing a probe: {e}"))?;
    let back = s3
        .get(&object)
        .map_err(|e| format!("reading the probe: {e}"))?;
    s3.delete(&object)
        .map_err(|e| format!("deleting the probe: {e}"))?;
    if back.as_deref() != Some(probe.as_slice()) {
        return Err(format!(
            "{object}: the probe read back is not what was written"
        ));
    }
    let mut state = State::load_for(paths, which);
    state.reached = Some(Utc::now());
    state.save_for(paths, which)?;
    Ok(vec![format!(
        "{} answers: listed ({} copies), a probe written, read back and deleted",
        target.describe(),
        all.iter().filter(|r| r.whole).count()
    )])
}

fn key_show(paths: &Paths) -> Result<Vec<String>, String> {
    let key = BackupKey::load(&key_file(paths))?;
    let mut state = State::load(paths);
    state.key_shown = Some(Utc::now());
    state.save(paths)?;
    eprintln!(
        "the backup key {}: keep this line off this server (a password manager, a \
         safe); with the target it reads every copy",
        key.id()
    );
    Ok(vec![key.text()])
}

fn key_import(paths: &Paths, replace: bool) -> Result<Vec<String>, String> {
    let new = BackupKey::parse(&read_secret("backup key (qdbk1:…)")?)?;
    let file = key_file(paths);
    if let Ok(old) = BackupKey::load(&file) {
        if old == new {
            return Ok(vec![format!(
                "the backup key {} is already this server's",
                new.id()
            )]);
        }
        if !replace {
            return Err(format!(
                "this server holds the backup key {}: --replace to put {} in its place \
                 (the old one is kept beside it)",
                old.id(),
                new.id()
            ));
        }
        let kept = file.with_file_name(format!("backup.key.{}", old.id()));
        super::write_secret(&kept, format!("{}\n", old.text()).as_bytes())?;
    }
    super::write_secret(&file, format!("{}\n", new.text()).as_bytes())?;
    let mut state = State::load(paths);
    // The person holds it already: they typed it.
    state.key_shown = Some(Utc::now());
    state.save(paths)?;
    Ok(vec![format!(
        "the backup key {} imported to {}",
        new.id(),
        file.display()
    )])
}
