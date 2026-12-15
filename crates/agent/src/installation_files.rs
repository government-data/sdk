//! The installation's own files in a backup (decision 0034, point 3): what
//! a new master needs, besides the databases and the modules' volumes and
//! keys, to be the same installation again.
//!
//! - every module's `.env` and every file under its `secrets/` (the
//!   agent writes them: the modules' database passwords, which the
//!   restored roles carry, OIDC client secrets, the lake's root keys and
//!   stores' keys, the role secrets it hands the core);
//! - the core's `ca/` (the machines' CA: the joined machines trust it and
//!   the restored database names their certificates) and `certs/` (the
//!   web's certificate that CA signed);
//! - `/etc/government-data/configuration.yaml` (`qd config init`);
//! - `/var/lib/government-data/configuration/`: the configuration releases
//!   the agent applied, their archives and its state (`qd config status`,
//!   and the release whose dashboards a module added again imports).
//!
//! Each file is copied into `installation/` of the backup with its owner,
//! group and mode listed in [`LIST`], and each folder holding one with its
//! own, so a restore makes them as they were. A volume a backup copied
//! (`modules.json`) is listed by its Docker name and labels in
//! [`VOLUMES`], so a new server makes it before its module ever ran.
//!
//! Only `qd restore --from-remote` puts them back (an update's own restore
//! leaves the files of the version it goes back to as they are).

use std::collections::BTreeMap;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The list of files, in a backup's directory.
pub const LIST: &str = "installation.json";
/// The copies, under the backup's directory.
pub const DIR: &str = "installation";
/// The volumes' Docker names, in a backup's directory.
pub const VOLUMES: &str = "volumes.json";

/// Which folder a path is under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Root {
    /// `/opt/government-data`.
    Install,
    /// `/etc/government-data`.
    Config,
    /// `/var/lib/government-data`.
    Data,
}

/// The three folders a backup takes files from.
#[derive(Debug, Clone, Copy)]
pub struct Roots<'a> {
    pub install: &'a Path,
    pub config: &'a Path,
    pub data: &'a Path,
}

impl<'a> Roots<'a> {
    /// The installation's own folders.
    pub fn of(paths: &'a crate::paths::Paths) -> Self {
        Self {
            install: paths.install_dir(),
            config: paths.config_dir(),
            data: paths.data_dir(),
        }
    }
}

/// A file or a folder, as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub root: Root,
    /// Relative to its root, `/`-separated.
    pub path: String,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
}

/// What [`LIST`] holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    /// Folders first, parents before children.
    pub dirs: Vec<Entry>,
    pub files: Vec<Entry>,
}

/// A volume of a module by its Docker name and labels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeName {
    pub module: String,
    pub service: String,
    /// Its path in the service's container.
    pub path: String,
    /// Docker's name (`quality_dolt-data`).
    pub name: String,
    /// Compose's labels (`com.docker.compose.*`), so that Compose takes it
    /// as its own.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// The archive, relative to the backup.
    pub file: String,
}

fn root_dir<'a>(root: Root, roots: &Roots<'a>) -> &'a Path {
    match root {
        Root::Install => roots.install,
        Root::Config => roots.config,
        Root::Data => roots.data,
    }
}

/// The agent's configuration releases, under the data folder.
const CONFIGURATION: &str = "configuration";

/// A listed path that stays under its root: plain segments only.
fn plain(path: &str) -> Result<PathBuf, String> {
    let p = Path::new(path);
    let ok = !path.is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)));
    if ok {
        Ok(p.to_path_buf())
    } else {
        Err(format!("{path:?} is not a path under the installation"))
    }
}

fn entry(root: Root, base: &Path, rel: &Path) -> Result<Entry, String> {
    let full = base.join(rel);
    let m = std::fs::symlink_metadata(&full).map_err(|e| format!("{}: {e}", full.display()))?;
    Ok(Entry {
        root,
        path: rel.to_string_lossy().into_owned(),
        uid: m.uid(),
        gid: m.gid(),
        mode: m.mode() & 0o7777,
    })
}

/// Every regular file under `base/rel`, relative to `base`, with every
/// folder on the way (itself included); none when it is not there.
fn walk(base: &Path, rel: &Path, dirs: &mut Vec<PathBuf>, files: &mut Vec<PathBuf>) {
    let full = base.join(rel);
    let Ok(read) = std::fs::read_dir(&full) else {
        return;
    };
    dirs.push(rel.to_path_buf());
    let mut names: Vec<_> = read.flatten().collect();
    names.sort_by_key(std::fs::DirEntry::file_name);
    for e in names {
        let Ok(t) = e.file_type() else { continue };
        let r = rel.join(e.file_name());
        if t.is_dir() {
            walk(base, &r, dirs, files);
        } else if t.is_file() {
            files.push(r);
        }
    }
}

/// Paths under their root.
type Rooted = Vec<(Root, PathBuf)>;

/// What is backed up of the roots: `(dirs, files)` relative to their roots.
fn chosen(roots: &Roots<'_>) -> (Rooted, Rooted) {
    let (install, config) = (roots.install, roots.config);
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut modules: Vec<PathBuf> = std::fs::read_dir(install)
        .map(|d| {
            d.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| PathBuf::from(e.file_name()))
                .collect()
        })
        .unwrap_or_default();
    modules.sort();
    for m in modules {
        let mut d = Vec::new();
        let mut f = Vec::new();
        if install.join(&m).join(".env").is_file() {
            f.push(m.join(".env"));
        }
        walk(install, &m.join("secrets"), &mut d, &mut f);
        if m.as_os_str() == "core" {
            walk(install, &m.join("ca"), &mut d, &mut f);
            walk(install, &m.join("certs"), &mut d, &mut f);
        }
        if f.is_empty() {
            continue;
        }
        dirs.push((Root::Install, m.clone()));
        dirs.extend(d.into_iter().map(|p| (Root::Install, p)));
        files.extend(f.into_iter().map(|p| (Root::Install, p)));
    }
    if config.join("configuration.yaml").is_file() {
        files.push((Root::Config, PathBuf::from("configuration.yaml")));
    }
    let mut d = Vec::new();
    let mut f = Vec::new();
    walk(roots.data, Path::new(CONFIGURATION), &mut d, &mut f);
    if !f.is_empty() {
        dirs.extend(d.into_iter().map(|p| (Root::Data, p)));
        files.extend(f.into_iter().map(|p| (Root::Data, p)));
    }
    (dirs, files)
}

fn copy_name(root: Root, path: &str) -> String {
    let r = match root {
        Root::Install => "opt",
        Root::Config => "etc",
        Root::Data => "var",
    };
    format!("{DIR}/{r}/{path}")
}

/// The installation's files copied into the backup at `dir` and listed in
/// [`LIST`]: how many files.
pub fn back_up(roots: &Roots<'_>, dir: &Path) -> Result<usize, String> {
    let (dirs, files) = chosen(roots);
    let mut list = List::default();
    for (root, rel) in &dirs {
        list.dirs.push(entry(*root, root_dir(*root, roots), rel)?);
    }
    for (root, rel) in &files {
        let base = root_dir(*root, roots);
        let e = entry(*root, base, rel)?;
        let from = base.join(rel);
        let to = dir.join(copy_name(*root, &e.path));
        if let Some(parent) = to.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let bytes = std::fs::read(&from).map_err(|e| format!("{}: {e}", from.display()))?;
        write_whole(&to, &bytes, 0o600)?;
        if std::fs::read(&to).map_err(|e| format!("{}: {e}", to.display()))? != bytes {
            return Err(format!("{} does not read back as it was", to.display()));
        }
        list.files.push(e);
    }
    let json = serde_json::to_vec_pretty(&list).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(LIST), json).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(list.files.len())
}

/// The list of the backup at `dir`: none in a backup from before it.
pub fn list(dir: &Path) -> Result<Option<List>, String> {
    let file = dir.join(LIST);
    match std::fs::read(&file) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| format!("{}: {e}", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// The volumes' names of the backup at `dir` (none listed: empty).
pub fn volumes(dir: &Path) -> Result<Vec<VolumeName>, String> {
    let file = dir.join(VOLUMES);
    match std::fs::read(&file) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// Every file [`LIST`] names put back with its owner, group and mode, its
/// folders made (or set) as they were: how many files. Owners are set
/// only when running as root (tests run as a person).
pub fn restore(dir: &Path, roots: &Roots<'_>) -> Result<usize, String> {
    let Some(list) = list(dir)? else {
        return Err(format!(
            "{} has no {LIST}: a backup from before the installation's files were in it; \
             it cannot make a new server the same installation",
            dir.display()
        ));
    };
    let root = nix_root();
    for d in &list.dirs {
        let target = root_dir(d.root, roots).join(plain(&d.path)?);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&target)
            .map_err(|e| format!("{}: {e}", target.display()))?;
        set_meta(&target, d, root)?;
    }
    for f in &list.files {
        plain(&f.path)?;
        let from = dir.join(copy_name(f.root, &f.path));
        let target = root_dir(f.root, roots).join(&f.path);
        if let Some(parent) = target.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let bytes = std::fs::read(&from).map_err(|e| format!("{}: {e}", from.display()))?;
        write_whole(&target, &bytes, 0o600)?;
        set_meta(&target, f, root)?;
    }
    Ok(list.files.len())
}

/// Whether this process runs as root (`/proc/self` is owned by its user).
fn nix_root() -> bool {
    std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
}

fn set_meta(path: &Path, e: &Entry, root: bool) -> Result<(), String> {
    let what = |err: std::io::Error| format!("{}: {err}", path.display());
    if root {
        std::os::unix::fs::chown(path, Some(e.uid), Some(e.gid)).map_err(what)?;
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(e.mode)).map_err(what)
}

fn write_whole(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut partial = path.as_os_str().to_owned();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    let write = || -> std::io::Result<()> {
        let _ = std::fs::remove_file(&partial);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&partial)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&partial, path)
    };
    write().map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
#[path = "installation_files_tests.rs"]
mod tests;
