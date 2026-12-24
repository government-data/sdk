//! Every package file a machine role's service bind mounts is in the
//! package. A joined machine gets only what the package holds, and the
//! agent cannot tell the core a role whose mounted path is missing, so its
//! machines would get nothing of the module (2026-12-24: lake-rustfs's
//! `./lake`, an empty folder git does not keep, took the lake off its
//! machine during an update). `publish` refuses a version whose packages
//! mount a path they lack in a role, naming each.
//!
//! Read as the agent tells roles (`agent::module_roles`): the services of
//! each `topology` role and of `every_machine`, from `compose.yml`, their
//! bind sources relative to the package (`./x`). The master's own services
//! may mount what the agent writes at install (`certs/`, `secrets/`): not
//! checked.

use std::path::Path;

use super::input::LocalPackage;

/// What `module`'s roles mount and its files under `dir` lack, one entry
/// each.
pub fn faults(
    module: &str,
    manifest: &module_manifest::Manifest,
    dir: &Path,
) -> Result<Vec<String>, String> {
    let Some(topology) = &manifest.topology else {
        return Ok(Vec::new());
    };
    let text = match std::fs::read_to_string(dir.join("compose.yml")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("compose.yml: {e}")),
    };
    let compose: serde_json::Value =
        serde_saphyr::from_str(&text).map_err(|e| format!("compose.yml: {e}"))?;
    let services = compose.get("services").and_then(|s| s.as_object());
    let mut roles: Vec<(String, Vec<String>)> = topology
        .roles
        .iter()
        .map(|r| (r.name.clone(), r.services.clone()))
        .collect();
    if let Some(every) = &topology.every_machine {
        roles.push((
            agent::module_roles::EVERY_MACHINE_ROLE.into(),
            every.services.clone(),
        ));
    }
    let mut out = Vec::new();
    for (role, names) in roles {
        for name in names {
            let volumes = services
                .and_then(|s| s.get(&name))
                .and_then(|s| s.get("volumes"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let paths = match agent::role_files::mounted(&volumes) {
                Ok(p) => p,
                Err(e) => {
                    out.push(format!("{module}/{name} (role {role}): {e}"));
                    continue;
                }
            };
            for path in paths {
                let full = if path.is_empty() {
                    dir.to_path_buf()
                } else {
                    dir.join(&path)
                };
                if std::fs::symlink_metadata(&full).is_err() {
                    let line = format!(
                        "{module}/{name} (role {role}): compose.yml mounts ./{path}, which the \
                         package lacks (an empty folder needs a file in it, such as a README, \
                         to be packed)"
                    );
                    if !out.contains(&line) {
                        out.push(line);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Every package's missing mounts; a package without a manifest or whose
/// files cannot be read is left to the checks that read them.
pub fn check(
    packages: &[LocalPackage],
    manifests: &std::collections::BTreeMap<String, module_manifest::Manifest>,
) -> Result<(), String> {
    let mut all = Vec::new();
    for p in packages {
        let Some(manifest) = manifests.get(&p.module) else {
            continue;
        };
        if let Ok(found) = super::volumes::with_files(p, |dir| faults(&p.module, manifest, dir)) {
            all.extend(found);
        }
    }
    if all.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "a machine role mounts a path its package lacks (its machines would get nothing \
             of the module):\n  {}",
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

    const COMPOSE: &str = "services:\n  rustfs:\n    volumes:\n      \
        - ./lake:/etc/qd/lake:ro\n      - ./compose/tls.sh:/tls.sh:ro\n      \
        - ${QD_SECRETS}/x:/x:ro\n      - data:/data\n  \
        gate:\n    volumes:\n      - type: bind\n        source: ./gate\n        target: /g\n  \
        alloy:\n    volumes:\n      - ./alloy:/etc/alloy:ro\n  \
        master:\n    volumes:\n      - ./certs:/certs:ro\n";

    fn manifest() -> module_manifest::Manifest {
        module_manifest::Manifest::parse(
            "name: lake-rustfs\nversion: 0.8.4\ntopology:\n  roles:\n    \
             - { name: lake, services: [rustfs, gate], strategy: all }\n    \
             - { name: lake-replica, services: [rustfs], strategy: all }\n  \
             every_machine:\n    services: [alloy]\n",
        )
        .unwrap()
    }

    #[test]
    fn a_path_a_role_mounts_and_the_package_lacks_is_named_once() {
        let d = dir(
            "lake",
            &[("compose.yml", COMPOSE), ("compose/tls.sh", "#!/bin/sh\n")],
        );
        let found = faults("lake-rustfs", &manifest(), &d).unwrap();
        assert_eq!(found.len(), 4, "{found:#?}");
        assert!(found[0].starts_with(
            "lake-rustfs/rustfs (role lake): compose.yml mounts ./lake, which the package lacks"
        ));
        assert!(found[1].starts_with("lake-rustfs/gate (role lake): compose.yml mounts ./gate"));
        assert!(found[2]
            .starts_with("lake-rustfs/rustfs (role lake-replica): compose.yml mounts ./lake"));
        assert!(found[3]
            .starts_with("lake-rustfs/alloy (role every-machine): compose.yml mounts ./alloy"));
        assert!(
            !found.iter().any(|f| f.contains("certs")),
            "the master's own service is not a role's"
        );
        for d2 in ["lake", "gate", "alloy"] {
            std::fs::create_dir_all(d.join(d2)).unwrap();
        }
        assert!(faults("lake-rustfs", &manifest(), &d).unwrap().is_empty());
        std::fs::remove_dir_all(d).unwrap();
        let no_roles = module_manifest::Manifest::parse("name: m\nversion: 1.0.0\n").unwrap();
        assert!(
            faults("m", &no_roles, &dir("none", &[("compose.yml", COMPOSE)]))
                .unwrap()
                .is_empty()
        );
    }
}
