//! A module's package as a file: a gzipped tar read and written in the
//! agent's own process (no `tar` command). Only regular files and
//! directories with plain relative paths are taken from a package; a link,
//! a device, an absolute path or a `..` refuses the whole package. A pax
//! global header (`git archive` writes one first) is metadata and is
//! skipped; per-file pax headers are read by the `tar` crate itself.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use tar::{Archive, Builder, EntryType, Header};

/// A package's member as a plain relative path, or why not.
fn member_path(path: &Path) -> Result<Option<PathBuf>, String> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::Normal(p) => out.push(p),
            _ => {
                return Err(format!(
                    "the package has a path it may not have: {}",
                    path.display()
                ))
            }
        }
    }
    Ok((!out.as_os_str().is_empty()).then_some(out))
}

/// A pax global header: metadata for the whole archive, never a member.
fn is_global_header(kind: EntryType) -> bool {
    kind == EntryType::XGlobalHeader
}

fn open(package: &Path) -> Result<Archive<GzDecoder<File>>, String> {
    let f = File::open(package).map_err(|e| format!("{}: {e}", package.display()))?;
    Ok(Archive::new(GzDecoder::new(f)))
}

/// How much a package may unpack to. The largest real package unpacks to
/// under 300 KB with no file over 50 KB: these are far above, and only
/// stop a package that would fill the disk (a gzip bomb).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// The bytes of one file.
    pub entry: u64,
    /// The bytes of every file together.
    pub total: u64,
}

impl Limits {
    pub(crate) const PACKAGE: Limits = Limits {
        entry: 64 << 20,
        total: 256 << 20,
    };
}

/// A checked member of a package.
enum Member<'a> {
    Dir(PathBuf),
    /// A regular file, its mode and its bytes (no more than its header's
    /// size, which is within the limits).
    File {
        rel: PathBuf,
        mode: u32,
        data: &'a mut dyn Read,
    },
}

/// Read every member of `package`, checked (plain relative path, a regular
/// file or a directory, within `limits`), handing each to `each`; or why
/// the package is refused. A package with no file is refused.
fn walk(
    package: &Path,
    limits: Limits,
    mut each: impl FnMut(Member<'_>) -> Result<(), String>,
) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", package.display());
    let mut archive = open(package)?;
    let mut total: u64 = 0;
    let mut files = 0usize;
    for entry in archive.entries().map_err(fail)? {
        let mut entry = entry.map_err(fail)?;
        let path = entry.path().map_err(fail)?.into_owned();
        let kind = entry.header().entry_type();
        if is_global_header(kind) {
            continue;
        }
        let Some(rel) = member_path(&path)? else {
            continue;
        };
        match kind {
            EntryType::Regular => {
                let size = entry.header().size().map_err(fail)?;
                total = total.saturating_add(size);
                if size > limits.entry || total > limits.total {
                    return Err(format!(
                        "the package is too big to unpack: {} is {size} bytes \
                         (at most {} a file, {} in all)",
                        path.display(),
                        limits.entry,
                        limits.total
                    ));
                }
                let mode = entry.header().mode().map_err(fail)?;
                files += 1;
                each(Member::File {
                    rel,
                    mode,
                    data: &mut (&mut entry).take(size),
                })?;
            }
            EntryType::Directory => each(Member::Dir(rel))?,
            other => {
                return Err(format!(
                    "the package has {} that is not a file or a directory ({other:?})",
                    path.display()
                ))
            }
        }
    }
    if files == 0 {
        return Err(format!("{} holds no file", package.display()));
    }
    Ok(())
}
/// Every regular file of a package, checked; or why it is refused.
pub fn listing(package: &Path) -> Result<Vec<String>, String> {
    let mut files = BTreeSet::new();
    walk(package, Limits::PACKAGE, |m| {
        if let Member::File { rel, .. } = m {
            files.insert(rel.to_string_lossy().into_owned());
        }
        Ok(())
    })?;
    Ok(files.into_iter().collect())
}

/// Extract `package` into the new `dir`, checking it as it goes (as
/// [`listing`] does): a link, a device, a path out of it, a file where a
/// directory goes or a package too big to unpack refuses it, with what
/// was written left in `dir` for the caller to remove.
pub fn extract(package: &Path, dir: &Path) -> Result<(), String> {
    extract_within(package, dir, Limits::PACKAGE)
}

pub(crate) fn extract_within(package: &Path, dir: &Path, limits: Limits) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", package.display());
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    walk(package, limits, |m| match m {
        Member::Dir(rel) => {
            let to = dir.join(rel);
            std::fs::create_dir_all(&to).map_err(|e| format!("{}: {e}", to.display()))
        }
        Member::File { rel, mode, data } => {
            let to = dir.join(rel);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            // Executable or not, readable by all, writable by the owner only.
            let mode = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
            let mut bytes = Vec::new();
            data.read_to_end(&mut bytes).map_err(fail)?;
            write_file(&to, &bytes, mode)
        }
    })?;
    open_modes(dir)
}

/// `dir` and every directory under it 0755, every file 0644, or 0755 if
/// it is executable: set whatever the umask, since a version's files are
/// read by the containers' own users (PostgreSQL's init scripts, a
/// bind-mounted configuration). A package holds no secret.
pub fn open_modes(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fn walk(path: &Path) -> std::io::Result<()> {
        let meta = std::fs::symlink_metadata(path)?;
        let mode = if meta.is_dir() {
            for entry in std::fs::read_dir(path)? {
                walk(&entry?.path())?;
            }
            0o755
        } else if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
            0o755
        } else if meta.is_file() {
            0o644
        } else {
            return Ok(());
        };
        if meta.permissions().mode() & 0o7777 != mode {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }
    walk(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

fn write_file(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(path)?;
        // Whatever the umask: the mode is the package's, not the agent's.
        f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
        f.write_all(bytes)?;
        f.sync_all()
    };
    write().map_err(|e| format!("{}: {e}", path.display()))
}

/// Every regular file under `dir`, relative to it.
pub fn files_under(dir: &Path) -> Result<Vec<String>, String> {
    fn walk(root: &Path, rel: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(root.join(rel))? {
            let entry = entry?;
            let rel = rel.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(root, &rel, out)?;
            } else if kind.is_file() {
                out.push(rel.to_string_lossy().into_owned());
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, Path::new(""), &mut out).map_err(|e| format!("{}: {e}", dir.display()))?;
    out.sort();
    Ok(out)
}

/// Write `dir`'s regular files as a package at `to`: to a temporary file
/// written to disk, then renamed. Returns the files.
pub fn pack(dir: &Path, to: &Path) -> Result<Vec<String>, String> {
    let files = files_under(dir)?;
    let partial = to.with_extension("gz.partial");
    let fail = |e: std::io::Error| format!("{}: {e}", partial.display());
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(fail)?;
    }
    let _ = std::fs::remove_file(&partial);
    let mut tar = Builder::new(GzEncoder::new(
        File::create(&partial).map_err(fail)?,
        flate2::Compression::default(),
    ));
    for rel in &files {
        let mut header = Header::new_gnu();
        let bytes = std::fs::read(dir.join(rel)).map_err(fail)?;
        let meta = std::fs::metadata(dir.join(rel)).map_err(fail)?;
        header.set_size(bytes.len() as u64);
        header.set_mode(std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777);
        header.set_cksum();
        tar.append_data(&mut header, rel, bytes.as_slice())
            .map_err(fail)?;
    }
    let file = tar.into_inner().map_err(fail)?.finish().map_err(fail)?;
    file.sync_all().map_err(fail)?;
    std::fs::rename(&partial, to).map_err(fail)?;
    Ok(files)
}

#[cfg(test)]
#[path = "package_archive_tests.rs"]
mod tests;
