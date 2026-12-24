//! Every volume a package's Compose files declare is decided for the
//! backups (decision 0034): its manifest's `data.volumes` names it, either
//! critical (backed up, or its replica) or `critical: false` (left out, the
//! manifest's comment saying why). `publish` refuses a version whose
//! packages leave one out, naming each, so a new volume cannot slip out of
//! the backups unseen.
//!
//! The top-level `volumes:` of `compose.yml` are read, and of every file it
//! includes (`include:`, a path or `path:` as one or a list, relative to
//! the package), a `${VAR:-default}` read as its default; `external`
//! volumes are not the package's and are skipped.

use std::collections::BTreeSet;
use std::path::Path;

use super::input::LocalPackage;

/// `${VAR:-default}` as its default; `None` when another variable form
/// remains (the file cannot be named here).
fn resolve(path: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = path;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find('}')?;
        let (_, default) = after[..end].split_once(":-")?;
        out.push_str(default);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// The files a Compose file includes, relative to the package.
pub(super) fn includes(compose: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(items) = compose.get("include").and_then(|i| i.as_array()) else {
        return out;
    };
    for item in items {
        let paths = match item {
            serde_json::Value::String(s) => vec![s.clone()],
            serde_json::Value::Object(o) => match o.get("path") {
                Some(serde_json::Value::String(s)) => vec![s.clone()],
                Some(serde_json::Value::Array(a)) => a
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        out.extend(paths.iter().filter_map(|p| resolve(p)));
    }
    out
}

/// The volumes `compose.yml` and what it includes declare, under `dir`.
pub fn declared(dir: &Path) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    let mut todo = vec!["compose.yml".to_string()];
    let mut seen = BTreeSet::new();
    while let Some(rel) = todo.pop() {
        if !seen.insert(rel.clone()) {
            continue;
        }
        let file = dir.join(&rel);
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && rel == "compose.yml" => {
                return Ok(names)
            }
            Err(e) => return Err(format!("{rel}: {e}")),
        };
        let compose: serde_json::Value =
            serde_saphyr::from_str(&text).map_err(|e| format!("{rel}: {e}"))?;
        if let Some(volumes) = compose.get("volumes").and_then(|v| v.as_object()) {
            for (name, v) in volumes {
                let external = v
                    .get("external")
                    .is_some_and(|e| e.as_bool() == Some(true) || e.is_object());
                if !external {
                    names.insert(name.clone());
                }
            }
        }
        todo.extend(includes(&compose));
    }
    Ok(names)
}

/// What `module`'s manifest leaves undecided among `declared`.
pub fn faults(
    module: &str,
    declared: &BTreeSet<String>,
    manifest: &module_manifest::Manifest,
) -> Vec<String> {
    declared
        .iter()
        .filter(|v| !manifest.data.volumes.iter().any(|d| &d.name == *v))
        .map(|v| {
            format!(
                "{module}: volume {v} is not in data.volumes (critical, or critical: false \
                 with why)"
            )
        })
        .collect()
}

/// Every package's undecided volumes; a package without a manifest or
/// whose files cannot be read is left to the checks that read them.
pub fn check(
    packages: &[LocalPackage],
    manifests: &std::collections::BTreeMap<String, module_manifest::Manifest>,
) -> Result<(), String> {
    let mut all = Vec::new();
    for p in packages {
        let Some(manifest) = manifests.get(&p.module) else {
            continue;
        };
        if let Ok(names) = with_files(p, declared) {
            all.extend(faults(&p.module, &names, manifest));
        }
    }
    if all.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "volumes not decided for the backups (decision 0034):\n  {}",
            all.join("\n  ")
        ))
    }
}

/// `read` on `p`'s files, extracted into a folder of its own.
pub(super) fn with_files<T>(
    p: &LocalPackage,
    read: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    use rand_core::RngCore;
    let dir = std::env::temp_dir().join(format!(
        "qsdk-volumes-{}-{:016x}",
        std::process::id(),
        rand_core::OsRng.next_u64()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = dir.join("package.tar.gz");
    let files = dir.join("x");
    let done = std::fs::write(&file, &p.bytes)
        .map_err(|e| format!("{}: {e}", file.display()))
        .and_then(|()| agent::package_archive::extract(&file, &files))
        .and_then(|()| read(&files));
    let _ = std::fs::remove_dir_all(&dir);
    done.map_err(|e| format!("{}: {e}", p.module))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let d =
            std::env::temp_dir().join(format!("qsdk-volumes-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (path, text) in files {
            let f = d.join(path);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
        d
    }

    #[test]
    fn volumes_of_included_files_count_and_external_ones_do_not() {
        let d = dir(
            "include",
            &[
                (
                    "compose.yml",
                    "include:\n  - path:\n      - infra/a.yml\n      - infra/${MODE:-file}-ports.yml\n  \
                     - infra/b.yml\n  - infra/${UNSET}.yml\nvolumes:\n  top: {}\n  \
                     shared: { external: true }\n",
                ),
                ("infra/a.yml", "volumes:\n  pgdata:\n  backups: {}\n"),
                ("infra/file-ports.yml", "services: {}\n"),
                ("infra/b.yml", "volumes:\n  letsencrypt:\n"),
            ],
        );
        let names: Vec<String> = declared(&d).unwrap().into_iter().collect();
        assert_eq!(names, ["backups", "letsencrypt", "pgdata", "top"]);
    }

    #[test]
    fn a_volume_the_manifest_does_not_name_is_a_fault() {
        let m = module_manifest::Manifest::parse(
            "name: m\nversion: 1.0.0\ndata:\n  volumes:\n    \
             - { name: kept, service: s, path: /d }\n    \
             - { name: cache, service: s, path: /c, critical: false }\n",
        )
        .unwrap();
        let names: BTreeSet<String> = ["kept", "cache", "new"].map(String::from).into();
        assert_eq!(
            faults("m", &names, &m),
            ["m: volume new is not in data.volumes (critical, or critical: false with why)"]
        );
        assert!(declared(&dir("none", &[])).unwrap().is_empty());
    }
}
