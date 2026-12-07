//! `qd credentials sync` (decision 0013, ruling C1): what each installed
//! module's containers read, brought up to date now, for a person on the
//! server. For each module the agent provisions: its copy of the master's
//! machine certificate (`/opt/quality-data/<module>/machine/`) from the
//! core's, and its secret files given to its `secrets.uid`, `0400`, again.
//! The service brings the copies up to date before every round by itself.

use crate::machine_copies::MachineCopies;
use crate::module_secrets::ModuleSecrets;
use crate::modules::provision::provides_anything;
use crate::modules::provisioner::Provisioner;
use crate::paths::Paths;
use crate::CORE;

/// One line per module; an error naming every module that failed.
pub fn sync(paths: &Paths) -> Result<Vec<String>, String> {
    let source = Provisioner::new(paths, None, "unused").machine_source()?;
    let install = paths.install_dir();
    let copies = MachineCopies::new(paths);
    let secrets = ModuleSecrets::new(paths);
    let compose = crate::compose::DockerCompose::new(paths);
    let mut names: Vec<String> = std::fs::read_dir(install)
        .map_err(|e| format!("{}: {e}", install.display()))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != CORE)
        .collect();
    names.sort();
    let (mut lines, mut failed) = (Vec::new(), Vec::new());
    for name in names {
        let manifest = match crate::manifests::read(install, &name) {
            Ok(Some(m)) if provides_anything(&m) => m,
            Ok(_) => continue,
            Err(e) => {
                failed.push(format!("{name}: {e}"));
                continue;
            }
        };
        let uid = manifest.secrets.uid;
        let done = copies
            .copy(&source, &name, uid)
            .and_then(|wrote| Ok((wrote, secrets.give_all(&name, uid)?)));
        match done {
            Ok((wrote, given)) => {
                // Its containers read the certificate when they start.
                let restarted = wrote
                    && compose.restart_one(&name).unwrap_or_else(|e| {
                        failed.push(format!("{name}: restart: {e}"));
                        false
                    });
                lines.push(format!(
                    "{name}: machine certificate {}, {given} secret files, owner uid {uid}",
                    match (wrote, restarted) {
                        (true, true) => "copied, containers restarted",
                        (true, false) => "copied",
                        _ => "unchanged",
                    }
                ));
            }
            Err(e) => failed.push(format!("{name}: {e}")),
        }
    }
    if failed.is_empty() {
        Ok(lines)
    } else {
        Err(failed.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;

    #[test]
    fn every_provisioned_module_gets_its_copy_and_its_secrets_back() {
        let r = std::env::temp_dir().join(format!("agent-credentials-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        let paths = Paths::under(&r);
        let opt = paths.install_dir().to_path_buf();
        let uid = {
            std::fs::create_dir_all(opt.join("core/machine")).unwrap();
            std::fs::metadata(&opt).unwrap().uid()
        };
        assert!(sync(&paths).unwrap_err().contains("core/.env"));
        let source = opt.join("core/machine");
        std::fs::write(
            opt.join("core/.env"),
            format!("QD_MACHINE_DIR={}\n", source.display()),
        )
        .unwrap();
        std::fs::write(source.join("ca.crt"), "ca").unwrap();
        std::fs::write(source.join("machine.pem"), "pem").unwrap();
        let manifest = format!(
            "name: bi\nversion: 1.0.0\nsecrets: {{ uid: {uid}, generate: [{{ name: k }}] }}\n"
        );
        std::fs::create_dir_all(opt.join("bi/current")).unwrap();
        std::fs::write(opt.join("bi/current/module.yaml"), manifest).unwrap();
        // A module that gets nothing is left alone.
        std::fs::create_dir_all(opt.join("docs/current")).unwrap();
        std::fs::write(
            opt.join("docs/current/module.yaml"),
            "name: docs\nversion: 1.0.0\n",
        )
        .unwrap();
        std::fs::create_dir_all(opt.join("bi/secrets")).unwrap();
        let key = opt.join("bi/secrets/k");
        std::fs::write(&key, "v").unwrap();
        assert_eq!(
            sync(&paths).unwrap(),
            [format!(
                "bi: machine certificate copied, 1 secret files, owner uid {uid}"
            )]
        );
        assert_eq!(
            std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
            0o400
        );
        assert!(!opt.join("docs/machine").exists());
        assert_eq!(
            sync(&paths).unwrap()[0],
            format!("bi: machine certificate unchanged, 1 secret files, owner uid {uid}")
        );
        let copy = opt.join("bi/machine");
        std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&r).unwrap();
    }
}
