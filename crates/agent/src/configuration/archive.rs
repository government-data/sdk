//! A configuration release's archive read in the agent's own process (no
//! `tar` command): only regular files with plain relative paths, each
//! within its size, the whole within the package's; a link, a device, a
//! directory with a file's name, an absolute path, a `..` or a file twice
//! refuses the archive.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Component;

use config_model::paths::{check_package_size, check_size, MAX_FILE, MAX_PACKAGE};
use flate2::read::GzDecoder;
use tar::{Archive, EntryType};

/// Every file of the archive, by path.
pub fn members(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    check_package_size("the archive", bytes.len() as u64).map_err(|e| e.to_string())?;
    let mut tar = Archive::new(GzDecoder::new(bytes));
    let mut out = BTreeMap::new();
    let mut total = 0u64;
    let fail = |e: std::io::Error| format!("the archive is not a tar.gz: {e}");
    for entry in tar.entries().map_err(fail)? {
        let mut entry = entry.map_err(fail)?;
        let kind = entry.header().entry_type();
        if kind == EntryType::XGlobalHeader || kind == EntryType::Directory {
            continue;
        }
        let raw = entry.path().map_err(fail)?.into_owned();
        let mut parts = Vec::new();
        for c in raw.components() {
            match c {
                Component::Normal(p) => parts.push(p.to_string_lossy().into_owned()),
                Component::CurDir => {}
                _ => return Err(format!("the archive has a path it may not have: {raw:?}")),
            }
        }
        let path = parts.join("/");
        if path.is_empty() {
            return Err(format!("the archive has a path it may not have: {raw:?}"));
        }
        if kind != EntryType::Regular {
            return Err(format!("{path}: not a regular file (a link?): refused"));
        }
        let size = entry.header().size().map_err(fail)?;
        check_size(&path, size).map_err(|e| e.to_string())?;
        total += size;
        if total > MAX_PACKAGE {
            check_package_size("the archive's files", total).map_err(|e| e.to_string())?;
        }
        let mut body = Vec::new();
        (&mut entry)
            .take(MAX_FILE + 1)
            .read_to_end(&mut body)
            .map_err(fail)?;
        check_size(&path, body.len() as u64).map_err(|e| e.to_string())?;
        if out.insert(path.clone(), body).is_some() {
            return Err(format!("{path}: twice in the archive"));
        }
    }
    // `a` and `a/b`: a file where a directory goes, whatever their order.
    for path in out.keys() {
        let mut at = 0;
        while let Some(i) = path[at..].find('/') {
            let parent = &path[..at + i];
            if out.contains_key(parent) {
                return Err(format!(
                    "{parent}: a file and a directory ({path}) in the archive: refused"
                ));
            }
            at += i + 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "archive_tests.rs"]
mod tests;
