//! A local backup copied to the target and back (decision 0034).
//!
//! A backup `<name>` becomes, under the target's prefix:
//!
//! - `<name>/data/<n>.qdb`: its files cut in parts of at most [`PART`]
//!   bytes, each sealed on its own ([`super::crypt`]), numbered across
//!   the whole backup; the object names say nothing of the files;
//! - `<name>/manifest.qdb`, sealed, written **last**: the installation,
//!   the platform and module versions, the key's id, and per file its path
//!   in the backup, size, mode, SHA-256 and parts. A backup without it is
//!   not whole (cut short) and is never restored; retention removes it.
//!
//! Reading back checks each part's seal (key, name, bytes) and then each
//! file's size and SHA-256 against the manifest.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::crypt::BackupKey;
use super::store::Store;

/// The largest part, before sealing: 32 MiB.
pub const PART: usize = 32 * 1024 * 1024;
/// The manifest's object, under the backup's name.
pub const MANIFEST: &str = "manifest.qdb";

/// What a copy holds, sealed beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub name: String,
    pub created: DateTime<Utc>,
    pub installation: String,
    /// The platform version installed when it was copied, and its modules'.
    pub platform: String,
    pub modules: BTreeMap<String, String>,
    pub key_id: String,
    pub files: Vec<FileEntry>,
}

/// One file of the backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Relative to the backup's directory, `/`-separated.
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub mode: u32,
    /// Its parts: `data/<first>` … `data/<first + parts - 1>`.
    pub first: u64,
    pub parts: u64,
}

/// Who and what the copy is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub installation: String,
    pub platform: String,
    pub modules: BTreeMap<String, String>,
}

/// `prefix/rest`, the prefix without its slashes at either end.
pub fn key(prefix: &str, rest: &str) -> String {
    let p = prefix.trim_matches('/');
    if p.is_empty() {
        rest.to_string()
    } else {
        format!("{p}/{rest}")
    }
}

fn data_name(name: &str, n: u64) -> String {
    format!("{name}/data/{n:06}.qdb")
}

/// Every regular file under `dir`, relative, sorted.
fn files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        let here = dir.join(&rel);
        let entries = std::fs::read_dir(&here).map_err(|e| format!("{}: {e}", here.display()))?;
        for e in entries {
            let e = e.map_err(|e| format!("{}: {e}", here.display()))?;
            let t = e
                .file_type()
                .map_err(|err| format!("{}: {err}", here.display()))?;
            let r = rel.join(e.file_name());
            if t.is_dir() {
                todo.push(r);
            } else if t.is_file() {
                out.push(r);
            } else {
                return Err(format!(
                    "{}: neither a file nor a folder",
                    dir.join(&r).display()
                ));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// How a copy went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copied {
    pub files: usize,
    pub bytes: u64,
    pub objects: u64,
}

/// The backup at `dir` copied to `store` under `prefix`/`name`, sealed
/// with `key`, in parts of `part` bytes; the manifest last.
pub fn upload(
    store: &dyn Store,
    key_: &BackupKey,
    prefix: &str,
    dir: &Path,
    name: &str,
    about: &About,
    part: usize,
) -> Result<Copied, String> {
    if !dir.join("databases").is_file() {
        return Err(format!(
            "{}: not a whole backup (no `databases` list)",
            dir.display()
        ));
    }
    let mut entries = Vec::new();
    let (mut next, mut bytes) = (0u64, 0u64);
    let mut buf = vec![0u8; part];
    for rel in files(dir)? {
        let path = dir.join(&rel);
        let what = |e: std::io::Error| format!("{}: {e}", path.display());
        let mut f = std::fs::File::open(&path).map_err(what)?;
        let mode = f.metadata().map_err(what)?.permissions().mode() & 0o777;
        let (first, mut parts, mut size) = (next, 0u64, 0u64);
        let mut hash = Sha256::new();
        loop {
            let n = fill(&mut f, &mut buf).map_err(what)?;
            // An empty file is one empty part.
            if n == 0 && parts > 0 {
                break;
            }
            hash.update(&buf[..n]);
            let object = data_name(name, next);
            let sealed = key_.seal(&object, &buf[..n]);
            store
                .put(&key(prefix, &object), sealed)
                .map_err(|e| format!("copying {}: {e}", rel.display()))?;
            next += 1;
            parts += 1;
            size += n as u64;
            if n < part {
                break;
            }
        }
        bytes += size;
        entries.push(FileEntry {
            path: rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/"),
            size,
            sha256: hex::encode(hash.finalize()),
            mode,
            first,
            parts,
        });
    }
    let manifest = Manifest {
        format: 1,
        name: name.into(),
        created: Utc::now(),
        installation: about.installation.clone(),
        platform: about.platform.clone(),
        modules: about.modules.clone(),
        key_id: key_.id(),
        files: entries,
    };
    let json = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    let object = format!("{name}/{MANIFEST}");
    store
        .put(&key(prefix, &object), key_.seal(&object, &json))
        .map_err(|e| format!("copying the manifest: {e}"))?;
    Ok(Copied {
        files: manifest.files.len(),
        bytes,
        objects: next + 1,
    })
}

/// As many bytes as `buf` holds, fewer only at the end.
fn fill(f: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// The manifest of the copy `name`, opened with `key_`.
pub fn manifest(
    store: &dyn Store,
    key_: &BackupKey,
    prefix: &str,
    name: &str,
) -> Result<Manifest, String> {
    let object = format!("{name}/{MANIFEST}");
    let sealed = store
        .get(&key(prefix, &object))?
        .ok_or_else(|| format!("{name}: no whole off-host copy of that name"))?;
    let plain = key_
        .open(&object, &sealed)
        .map_err(|e| format!("{name}'s manifest {e}"))?;
    let m: Manifest =
        serde_json::from_slice(&plain).map_err(|e| format!("{name}'s manifest: {e}"))?;
    if m.name != name || m.format != 1 {
        return Err(format!(
            "{name}'s manifest names {} (format {})",
            m.name, m.format
        ));
    }
    Ok(m)
}

/// A file's path in the backup, only plain names (no `..`, not absolute).
fn safe(path: &str) -> Result<PathBuf, String> {
    let p = Path::new(path);
    if path.is_empty() || !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("the manifest names an unsafe path {path:?}"));
    }
    Ok(p.to_path_buf())
}

/// The copy `name` read back into `dest` (made `0700`, must not exist):
/// every part's seal and every file's size and SHA-256 checked. `dest` is
/// removed when anything fails.
pub fn download(
    store: &dyn Store,
    key_: &BackupKey,
    prefix: &str,
    name: &str,
    dest: &Path,
) -> Result<Manifest, String> {
    let m = manifest(store, key_, prefix, name)?;
    let done = write_files(store, key_, prefix, &m, dest);
    if done.is_err() {
        let _ = std::fs::remove_dir_all(dest);
    }
    done.map(|()| m)
}

/// Which key opened a copy: the server's, or one kept beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenedWith {
    Current,
    /// A key `backup key import --replace` kept (its id).
    Kept(String),
}

/// [`download`] with `key`; when it does not open the copy, with each of
/// `kept` (the keys kept beside it) in turn. The first error is the one
/// said when none opens it, with the kept keys tried named by id.
pub fn download_any(
    store: &dyn Store,
    key_: &BackupKey,
    kept: &[BackupKey],
    prefix: &str,
    name: &str,
    dest: &Path,
) -> Result<(Manifest, OpenedWith), String> {
    let first = match download(store, key_, prefix, name, dest) {
        Ok(m) => return Ok((m, OpenedWith::Current)),
        Err(e) => e,
    };
    let others: Vec<&BackupKey> = kept.iter().filter(|k| *k != key_).collect();
    if others.is_empty() {
        return Err(first);
    }
    for k in &others {
        if let Ok(m) = download(store, k, prefix, name, dest) {
            return Ok((m, OpenedWith::Kept(k.id())));
        }
    }
    let ids: Vec<String> = others.iter().map(|k| k.id()).collect();
    Err(format!(
        "{first}; the kept key(s) {} do not open it either",
        ids.join(", ")
    ))
}

fn write_files(
    store: &dyn Store,
    key_: &BackupKey,
    prefix: &str,
    m: &Manifest,
    dest: &Path,
) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = |d: &Path| {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(d)
            .map_err(|e| format!("{}: {e}", d.display()))
    };
    if dest.exists() {
        return Err(format!("{} is already there", dest.display()));
    }
    dir(dest)?;
    for f in &m.files {
        let rel = safe(&f.path)?;
        let path = dest.join(&rel);
        if let Some(parent) = path.parent() {
            dir(parent)?;
        }
        let what = |e: std::io::Error| format!("{}: {e}", path.display());
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(f.mode & 0o700 | 0o400)
            .open(&path)
            .map_err(what)?;
        let (mut hash, mut size) = (Sha256::new(), 0u64);
        for n in f.first..f.first + f.parts {
            let object = data_name(&m.name, n);
            let sealed = store
                .get(&key(prefix, &object))?
                .ok_or_else(|| format!("{}: part {object} is missing", f.path))?;
            let plain = key_
                .open(&object, &sealed)
                .map_err(|e| format!("{}: part {object} {e}", f.path))?;
            hash.update(&plain);
            size += plain.len() as u64;
            out.write_all(&plain).map_err(what)?;
        }
        out.sync_all().map_err(what)?;
        let sum = hex::encode(hash.finalize());
        if size != f.size || sum != f.sha256 {
            return Err(format!(
                "{}: read back {size} bytes with SHA-256 {sum}, the manifest says {} and {}",
                f.path, f.size, f.sha256
            ));
        }
    }
    if !dest.join("databases").is_file() {
        return Err(format!("{}: the copy has no `databases` list", m.name));
    }
    Ok(())
}
