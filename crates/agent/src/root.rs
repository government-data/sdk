//! `qd` runs as root (the qd battery, 2026-12-11): it reads the
//! installation's keys and certificates under `/etc/government-data` (0600,
//! root's), drives Docker and writes the agent's state. Run by another
//! user every command failed somewhere in the middle, each with its own
//! error; now it stops before doing anything, says to run it with `sudo`
//! and exits with status 2. What reads no file of the installation runs
//! for anyone: the usage, `version`, `code show`; and so does a command
//! given `--root DIR` (an installation laid out under a folder: tests and
//! development).
//!
//! No group is let read the rest: `status`, `doctor`, `origin show` and
//! `config status` read files kept 0600 for root (the agent's certificate
//! and key, the state with the origin's credentials' names) or call the
//! core with the agent's certificate; opening them to a group would open
//! the key.

use std::os::unix::fs::MetadataExt;

/// The commands that run as root (the others, `version` and `code`, read
/// nothing of the installation; an unknown one gets the usage).
const AS_ROOT: &[&str] = &[
    "enrol",
    "config",
    "check",
    "install",
    "lake-ready",
    "run",
    "update",
    "restore",
    "backup",
    "renew",
    "module",
    "status",
    "doctor",
    "admin-link",
    "credentials",
    "postgres",
    "origin",
];

/// Whether `command` needs root: [`AS_ROOT`]'s, unless under `--root DIR`.
pub fn needs_root(command: Option<&str>, under_root_dir: bool) -> bool {
    command.is_some_and(|c| !under_root_dir && AS_ROOT.contains(&c))
}

/// Whether this process runs as root (its effective user, as
/// `/proc/self` is owned by it); `true` when that cannot be read, so the
/// command goes on and says its own error.
pub fn is_root() -> bool {
    std::fs::metadata("/proc/self").map_or(true, |m| m.uid() == 0)
}

/// What a person reads: the command again, with `sudo`.
pub fn refusal(args: &[String]) -> String {
    let shown: Vec<String> = args.iter().map(|a| quoted(a)).collect();
    format!(
        "error: qd runs as root (it reads the installation's keys and certificates and drives \
         Docker): run it as root: sudo qd {}",
        shown.join(" ")
    )
    .trim_end()
    .to_string()
}

/// `a` as a shell reads it back.
fn quoted(a: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=@,+%".contains(c);
    if !a.is_empty() && a.chars().all(plain) {
        a.to_string()
    } else {
        format!("'{}'", a.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_needs_root_but_the_ones_that_read_nothing() {
        for c in [
            "status", "doctor", "renew", "origin", "config", "backup", "run", "update",
        ] {
            assert!(needs_root(Some(c), false), "{c}");
        }
        assert!(!needs_root(Some("version"), false));
        assert!(!needs_root(Some("code"), false));
        assert!(!needs_root(None, false), "the usage");
        assert!(!needs_root(Some("nonsense"), false), "the usage too");
        assert!(!needs_root(Some("status"), true), "under --root DIR");
    }

    #[test]
    fn the_refusal_gives_the_command_back_with_sudo() {
        let args = ["backup".to_string(), "verify".into(), "it's".into()];
        let r = refusal(&args);
        assert!(r.ends_with(r"sudo qd backup verify 'it'\''s'"), "{r}");
        assert!(r.contains("run it as root"));
    }
}
