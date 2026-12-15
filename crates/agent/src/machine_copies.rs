//! Each module's copy of the master's machine certificate (decision 0013,
//! ruling C1): a module's containers run as its `secrets.uid` (decision
//! 0009) and cannot read the core's machine directory (its `node`'s user,
//! `0700`), so the agent copies the two files every module reads into
//! `/opt/government-data/<module>/machine/`, which the module's `.env` names
//! as `QD_MACHINE_DIR`:
//!
//! - `ca.crt`, mode `0444`, and `machine.pem` (the certificate then the
//!   key), mode `0400`, owned by the uid;
//! - `revoked-serials` and `revoked-before`, mode `0444`, when the core's
//!   `node` has them (sdk decision 0034, second and third amendments): the
//!   installation's revoked certificates, which the modules' checks that
//!   do not ask the core read (the observability gate, Alloy's OTLP gate,
//!   the metrics ports); while the source has none, a copy keeps what it
//!   had;
//! - the folder owned by the uid, mode `0500`;
//! - each file written aside in the folder and renamed, and only when its
//!   bytes, owner or mode differ, so a container that watches the folder
//!   sees whole files and an unchanged certificate is never rewritten.
//!
//! The core's `node` renews the source; [`MachineCopies::sync`] brings
//! every copy up to it. No content reaches a log or an error.

use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::CORE;

/// The files copied, with their modes.
pub const FILES: [(&str, u32); 2] = [("ca.crt", 0o444), ("machine.pem", 0o400)];
/// Copied when the source has them, with their modes.
pub const OPTIONAL: [(&str, u32); 2] = [("revoked-serials", 0o444), ("revoked-before", 0o444)];
/// The copy's folder's name in a module's folder.
pub const DIR: &str = "machine";

/// The modules' copies under `/opt/government-data`.
#[derive(Debug, Clone)]
pub struct MachineCopies {
    install: PathBuf,
}

fn io<'a>(path: &'a Path, step: &'a str) -> impl FnOnce(std::io::Error) -> String + 'a {
    move |e| format!("{} ({step}): {e}", path.display())
}

impl MachineCopies {
    pub fn new(paths: &crate::paths::Paths) -> Self {
        Self {
            install: paths.install_dir().to_path_buf(),
        }
    }

    /// `/opt/government-data/<module>/machine`.
    pub fn dir(&self, module: &str) -> PathBuf {
        self.install.join(module).join(DIR)
    }

    /// `source`'s files copied for `module`, owned by `uid`; whether any
    /// file was written.
    pub fn copy(&self, source: &Path, module: &str, uid: u32) -> Result<bool, String> {
        let dir = self.dir(module);
        if dir == source || module == CORE {
            return Err(format!("{}: the source itself", dir.display()));
        }
        std::fs::create_dir_all(&dir).map_err(io(&dir, "make the copy's folder"))?;
        // Writable while the files are written, by whoever owns it.
        set_mode(&dir, 0o700)?;
        let mut wrote = false;
        let mut copied = Ok(());
        for (name, mode) in FILES {
            let from = source.join(name);
            copied = std::fs::read(&from)
                .map_err(io(&from, "read"))
                .and_then(|bytes| put(&dir, name, &bytes, mode, uid))
                .map(|w| wrote |= w);
            if copied.is_err() {
                break;
            }
        }
        if copied.is_ok() {
            for (name, mode) in OPTIONAL {
                let from = source.join(name);
                if !from.is_file() {
                    continue;
                }
                copied = std::fs::read(&from)
                    .map_err(io(&from, "read"))
                    .and_then(|bytes| put(&dir, name, &bytes, mode, uid))
                    .map(|w| wrote |= w);
                if copied.is_err() {
                    break;
                }
            }
        }
        // Closed again whatever happened; then given.
        let closed = set_mode(&dir, 0o500);
        copied?;
        closed?;
        give(&dir, uid)?;
        Ok(wrote)
    }

    /// Every module's copy brought up to `source`, each kept with the
    /// owner of its folder: the modules whose copy was written, and each
    /// module that failed with why (the others go on).
    pub fn sync(&self, source: &Path) -> (Vec<String>, Vec<(String, String)>) {
        let (mut written, mut failed) = (Vec::new(), Vec::new());
        let Ok(entries) = std::fs::read_dir(&self.install) else {
            return (written, failed);
        };
        let mut modules: Vec<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|m| m != CORE && self.dir(m).is_dir() && self.dir(m) != source)
            .collect();
        modules.sort();
        for m in modules {
            let copied = std::fs::metadata(self.dir(&m))
                .map_err(io(&self.dir(&m), "read its owner"))
                .and_then(|meta| self.copy(source, &m, meta.uid()));
            match copied {
                Ok(true) => written.push(m),
                Ok(false) => {}
                Err(e) => failed.push((m, e)),
            }
        }
        (written, failed)
    }
}

fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(io(path, "set its mode"))
}

/// `dir/name` with `bytes`, `mode` and owner `uid`, unless it already is:
/// written aside, synced and renamed. Whether it was written.
fn put(dir: &Path, name: &str, bytes: &[u8], mode: u32, uid: u32) -> Result<bool, String> {
    let file = dir.join(name);
    if let Ok(meta) = std::fs::symlink_metadata(&file) {
        let same = meta.is_file()
            && meta.uid() == uid
            && meta.permissions().mode() & 0o7777 == mode
            && std::fs::read(&file).is_ok_and(|b| b == bytes);
        if same {
            return Ok(false);
        }
    }
    // Its own name per process: a person's `qd credentials sync` and the
    // service may copy at once.
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(io(&tmp, "create"))?;
    let written = f
        .write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(io(&tmp, "write"))
        .and_then(|()| give(&tmp, uid))
        .and_then(|()| set_mode(&tmp, mode))
        .and_then(|()| std::fs::rename(&tmp, &file).map_err(io(&file, "rename into place")));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map(|()| true)
}

/// `path` owned by `uid`. Only root gives a file to another user: as any
/// other user, `uid` must be its own (the owner of a file it made).
fn give(path: &Path, uid: u32) -> Result<(), String> {
    let owner = std::fs::metadata(path)
        .map_err(io(path, "read its owner"))?
        .uid();
    if owner == uid {
        return Ok(());
    }
    std::os::unix::fs::chown(path, Some(uid), None).map_err(io(path, "set its owner"))
}

#[cfg(test)]
#[path = "machine_copies_tests.rs"]
mod tests;
