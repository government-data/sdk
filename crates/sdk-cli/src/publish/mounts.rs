//! Every package file a service bind mounts is in the package: the master's
//! Compose would make a missing folder empty, but a joined machine gets
//! only what the package holds, and the agent cannot tell the core a role
//! whose mounted path is missing, so its machines would get nothing of the
//! module (2026-12-24: lake-rustfs's `./lake`, an empty folder git does not
//! keep, took the lake off its machine during an update). `publish` refuses
//! a version whose packages mount a path they lack, naming each.
//!
//! The services of `compose.yml` and of every file it includes are read; a
//! source relative to the file that declares it (`./x`, `../x`, `.`) is the
//! package's; a source with a variable, absolute or `~` is not checked.

use std::collections::BTreeSet;
use std::path::Path;

use super::input::LocalPackage;

/// `base` (a folder in the package, `""` at its root) joined with
/// `source`, as a path in the package; `None` when it leaves the package.
fn in_package(base: &str, source: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    for seg in source.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// The bind sources relative to the file of a service's `volumes`.
fn sources(volumes: &[serde_json::Value]) -> Vec<String> {
    volumes
        .iter()
        .filter_map(|v| match v {
            serde_json::Value::String(short) => short.split_once(':').map(|(s, _)| s.to_string()),
            serde_json::Value::Object(long)
                if long.get("type").and_then(|t| t.as_str()) == Some("bind") =>
            {
                long.get("source")
                    .and_then(|s| s.as_str())
                    .map(str::to_string)
            }
            _ => None,
        })
        .filter(|s| (s == "." || s.starts_with("./") || s.starts_with("../")) && !s.contains('$'))
        .collect()
}

/// What `module`'s files under `dir` mount and lack, one entry each.
pub fn faults(module: &str, dir: &Path) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut todo = vec!["compose.yml".to_string()];
    let mut seen = BTreeSet::new();
    while let Some(rel) = todo.pop() {
        if !seen.insert(rel.clone()) {
            continue;
        }
        let text = match std::fs::read_to_string(dir.join(&rel)) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && rel == "compose.yml" => {
                return Ok(out)
            }
            Err(e) => return Err(format!("{rel}: {e}")),
        };
        let compose: serde_json::Value =
            serde_saphyr::from_str(&text).map_err(|e| format!("{rel}: {e}"))?;
        let base = Path::new(&rel)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(services) = compose.get("services").and_then(|s| s.as_object()) {
            for (name, service) in services {
                let volumes = service
                    .get("volumes")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                for source in sources(&volumes) {
                    match in_package(&base, &source) {
                        None => out.push(format!(
                            "{module}/{name}: {rel} mounts {source}, which leaves the package"
                        )),
                        Some(path) => {
                            let full = if path.is_empty() {
                                dir.to_path_buf()
                            } else {
                                dir.join(&path)
                            };
                            if std::fs::symlink_metadata(&full).is_err() {
                                out.push(format!(
                                    "{module}/{name}: {rel} mounts {source}, which the package \
                                     lacks ({path}; an empty folder needs a file in it, such as \
                                     a README, to be packed)"
                                ));
                            }
                        }
                    }
                }
            }
        }
        for inc in super::volumes::includes(&compose) {
            if let Some(path) = in_package(&base, &inc) {
                todo.push(path);
            }
        }
    }
    Ok(out)
}

/// Every package's missing mounts; a package whose files cannot be read is
/// left to the checks that read them.
pub fn check(packages: &[LocalPackage]) -> Result<(), String> {
    let mut all = Vec::new();
    for p in packages {
        if let Ok(found) = super::volumes::with_files(p, |dir| faults(&p.module, dir)) {
            all.extend(found);
        }
    }
    if all.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "a service mounts a path its package lacks (a joined machine would get nothing of \
             the module):\n  {}",
            all.join("\n  ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let d =
            std::env::temp_dir().join(format!("qsdk-mounts-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for (path, text) in files {
            let f = d.join(path);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
        d
    }

    #[test]
    fn a_mounted_path_the_package_lacks_is_named() {
        let d = dir(
            "lake",
            &[
                (
                    "compose.yml",
                    "include:\n  - infra/more.yml\nservices:\n  rustfs:\n    volumes:\n      \
                     - ./lake:/etc/qd/lake:ro\n      - ./compose/tls.sh:/tls.sh:ro\n      \
                     - ${QD_SECRETS}/x:/x:ro\n      - data:/data\n      - /etc/hosts:/h:ro\n  \
                     gate:\n    volumes:\n      - type: bind\n        source: ./gate\n        \
                     target: /g\n",
                ),
                ("compose/tls.sh", "#!/bin/sh\n"),
                (
                    "infra/more.yml",
                    "services:\n  extra:\n    volumes:\n      - ../compose/tls.sh:/t:ro\n      \
                     - ./conf:/c:ro\n      - ../../out:/o\n",
                ),
            ],
        );
        let mut found = faults("lake-rustfs", &d).unwrap();
        found.sort();
        assert_eq!(found.len(), 4, "{found:#?}");
        assert!(found[0].starts_with(
            "lake-rustfs/extra: infra/more.yml mounts ../../out, which leaves the package"
        ));
        assert!(found[1].starts_with(
            "lake-rustfs/extra: infra/more.yml mounts ./conf, which the package lacks (infra/conf;"
        ));
        assert!(found[2]
            .starts_with("lake-rustfs/gate: compose.yml mounts ./gate, which the package lacks"));
        assert!(found[3].starts_with(
            "lake-rustfs/rustfs: compose.yml mounts ./lake, which the package lacks (lake;"
        ));
        std::fs::create_dir_all(d.join("lake")).unwrap();
        std::fs::create_dir_all(d.join("gate")).unwrap();
        std::fs::create_dir_all(d.join("infra/conf")).unwrap();
        assert_eq!(
            faults("lake-rustfs", &d).unwrap().len(),
            1,
            "only the escape"
        );
        std::fs::remove_dir_all(d).unwrap();
        assert!(faults("m", &dir("none", &[])).unwrap().is_empty());
    }
}
