//! What each module's containers were last created from (gap 7 of the
//! update tests, 2026-12-09): a fingerprint of everything its containers
//! take when Compose creates them, kept in `started.json` beside the
//! record. A start recreates a module only when its fingerprint differs
//! from the one its containers were created with; an unchanged one keeps
//! running (started again, not recreated, when something of it is down).
//!
//! The fingerprint is a SHA-256 over, in a fixed order:
//!
//! - the package put in `current/` (the version folder it names, and
//!   every file, by path and content: the `compose.yml`, the
//!   configuration its services bind-mount);
//! - the `.env` (its images, `IMAGE_*` pinned by digest, and every value
//!   the agent writes), as its sorted lines, so a line moved changes
//!   nothing;
//! - `ca.crt` (the database's CA), `secrets/` and `certs/` (the files its
//!   services read as Compose secrets or mounts).
//!
//! Left out on purpose: `machine/` (the machine's certificate, renewed in
//! place and watched by the services that read it), `hosts.yml` (the other
//! machines' names, written into the running containers in place by
//! [`super::DockerCompose::sync_hosts`]: a machine joining or retired
//! recreates nothing, load test 2026-12-09 finding 7), and the core's
//! `internal/` and `ca/` (written while it runs, read live by Traefik and
//! the API). What a module provides to another (an endpoint, a client's
//! secret) is written into the other's own `.env` or `secrets/`, so a
//! dependent whose inputs changed is recreated by its own fingerprint; a
//! dependent whose inputs did not change talks to the provider by name and
//! reconnects when the provider comes back, and is left running.
//!
//! The entry of a module is removed **before** its `up` and written after
//! it succeeds: a module whose `up` failed, or was cut short, has none and
//! is recreated by the next start (going back included).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::DockerCompose;

/// The files and folders of a module's directory that make its
/// fingerprint, besides `current/`.
const FILES: &[&str] = &[".env", "ca.crt"];
const FOLDERS: &[&str] = &["secrets", "certs"];

/// `started.json`: each module's fingerprint at its last successful `up`.
pub(super) type Started = BTreeMap<String, String>;

impl DockerCompose {
    /// Where the fingerprints are kept: beside the record.
    fn started_path(&self) -> PathBuf {
        self.record.with_file_name("started.json")
    }

    /// The fingerprints kept; none when the file is missing or unreadable
    /// (every module is then recreated, as before).
    pub(super) fn started(&self) -> Started {
        match std::fs::read(self.started_path()) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                tracing::warn!(
                    "{}: {e}; every module is recreated",
                    self.started_path().display()
                );
                Started::new()
            }),
            Err(_) => Started::new(),
        }
    }

    /// `module`'s entry set to `fingerprint`, or removed with `None`.
    pub(super) fn set_started(
        &self,
        module: &str,
        fingerprint: Option<&str>,
    ) -> Result<(), String> {
        let mut all = self.started();
        match fingerprint {
            Some(f) => all.insert(module.to_string(), f.to_string()),
            None => all.remove(module),
        };
        let json = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
        super::write_whole(&self.started_path(), &json, 0o600)
    }

    /// After a settings sync (mail, time zone) rewrote `module`'s `.env`
    /// or secrets and brought its running services up on them (Compose
    /// recreates a running service whose configuration changed): its kept
    /// fingerprint moves to the new one when it was `before`, the one of
    /// the files the containers had been created from. Otherwise the next
    /// start (an update that does not touch the module) would recreate it
    /// for a change its containers already took. A kept fingerprint that
    /// was already another (a start cut short, a changed package) is left
    /// as it is: that change is still to be applied.
    pub(super) fn follow_started(
        &self,
        module: &str,
        before: Option<String>,
    ) -> Result<(), String> {
        let Some(before) = before else {
            return Ok(());
        };
        if self.started().get(module) != Some(&before) {
            return Ok(());
        }
        let now = self.fingerprint(module)?;
        if now != before {
            self.set_started(module, Some(&now))?;
        }
        Ok(())
    }

    /// `module`'s fingerprint now; an error when a file cannot be read.
    pub(super) fn fingerprint(&self, module: &str) -> Result<String, String> {
        fingerprint(&self.install.join(module))
    }
}

/// The fingerprint of a module's directory `dir`.
pub(super) fn fingerprint(dir: &Path) -> Result<String, String> {
    let mut hash = Sha256::new();
    let mut add = |name: &str, content: &[u8]| {
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name.as_bytes());
        hash.update((content.len() as u64).to_be_bytes());
        hash.update(content);
    };
    let current = dir.join("current");
    // The folder `current` names: the containers' bind mounts resolve
    // through it when they are created, so a new version's folder is a
    // change even with the same files.
    match std::fs::read_link(&current) {
        Ok(target) => add("current ->", target.to_string_lossy().as_bytes()),
        Err(_) => add("current ->", b""),
    }
    let mut files = Vec::new();
    walk(&current, &current, &mut files)?;
    for (rel, path) in &files {
        add(&format!("current/{rel}"), &read(path)?);
    }
    for name in FILES {
        let path = dir.join(name);
        match std::fs::read(&path) {
            Ok(bytes) if *name == ".env" => add(name, &env_lines(&bytes)),
            Ok(bytes) => add(name, &bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => add(name, b"\0absent"),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    for folder in FOLDERS {
        let root = dir.join(folder);
        let mut files = Vec::new();
        walk(&root, &root, &mut files)?;
        for (rel, path) in &files {
            add(&format!("{folder}/{rel}"), &read(path)?);
        }
    }
    Ok(hex::encode(hash.finalize()))
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// A `.env`'s meaningful lines, sorted: the order the agent writes them in
/// does not matter to Compose.
fn env_lines(bytes: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    lines.sort_unstable();
    lines.join("\n").into_bytes()
}

/// Every file under `dir` (a missing one has none), by its path relative
/// to `root`, sorted; a symbolic link inside is read as its target's text.
fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    let mut entries: Vec<_> = entries
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        if kind.is_dir() {
            walk(root, &path, out)?;
        } else if kind.is_symlink() {
            let target =
                std::fs::read_link(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            out.push((
                format!("{rel} -> {}", target.display()),
                PathBuf::from("/dev/null"),
            ));
        } else {
            out.push((rel, path));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("agent-started-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("1.0.0/conf")).unwrap();
        std::os::unix::fs::symlink("1.0.0", d.join("current")).unwrap();
        std::fs::write(d.join("1.0.0/compose.yml"), "services: {}\n").unwrap();
        std::fs::write(d.join("1.0.0/conf/a.yml"), "a: 1\n").unwrap();
        std::fs::write(d.join(".env"), "A=1\nIMAGE_X=r@sha256:1\n").unwrap();
        d
    }

    #[test]
    fn it_changes_with_the_package_the_images_and_the_secrets_only() {
        let d = dir("changes");
        let first = fingerprint(&d).unwrap();
        assert_eq!(fingerprint(&d).unwrap(), first, "stable");
        // The .env's lines in another order: the same.
        std::fs::write(d.join(".env"), "IMAGE_X=r@sha256:1\n\nA=1\n").unwrap();
        assert_eq!(fingerprint(&d).unwrap(), first, "order and blank lines");
        // The machine's certificate renewed in place: the same.
        std::fs::create_dir_all(d.join("machine")).unwrap();
        std::fs::write(d.join("machine/machine.pem"), "x").unwrap();
        assert_eq!(fingerprint(&d).unwrap(), first, "machine/ left out");
        // Another machine's name: the same (written in place).
        std::fs::write(d.join("hosts.yml"), "services: {}\n").unwrap();
        assert_eq!(fingerprint(&d).unwrap(), first, "hosts.yml left out");
        // Another image.
        std::fs::write(d.join(".env"), "A=1\nIMAGE_X=r@sha256:2\n").unwrap();
        let image = fingerprint(&d).unwrap();
        assert_ne!(image, first);
        // A bind-mounted file of the package.
        std::fs::write(d.join("1.0.0/conf/a.yml"), "a: 2\n").unwrap();
        let conf = fingerprint(&d).unwrap();
        assert_ne!(conf, image);
        // A secret.
        std::fs::create_dir_all(d.join("secrets")).unwrap();
        std::fs::write(d.join("secrets/key"), "k").unwrap();
        assert_ne!(fingerprint(&d).unwrap(), conf);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn another_version_folder_is_a_change_even_with_the_same_files() {
        let d = dir("folder");
        let first = fingerprint(&d).unwrap();
        std::fs::rename(d.join("1.0.0"), d.join("1.0.1")).unwrap();
        std::fs::remove_file(d.join("current")).unwrap();
        std::os::unix::fs::symlink("1.0.1", d.join("current")).unwrap();
        assert_ne!(fingerprint(&d).unwrap(), first);
        std::fs::remove_dir_all(d).unwrap();
    }
}
