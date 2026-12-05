//! The dashboards of an entity's configuration release imported by the
//! module that consumes them (decision 0024, point 14): its manifest's
//! `configuration` names a one-shot service; the agent runs it with
//! `docker compose run --rm`, the release's `dashboards/` mounted
//! read-only at the manifest's `path` and a backup folder beside it, where
//! the service exports what it will overwrite before it imports. The
//! service's last line on standard output is `{"uuids": [...]}`, what it
//! imported. The agent names no module.

use std::path::Path;

use module_manifest::Manifest;
use serde::Deserialize;

use super::DockerCompose;
use crate::configuration::files::DashboardsImporter;
use crate::configuration::state::Dashboards;

/// What the release's part is called in a manifest.
const DASHBOARDS: &str = "dashboards";

#[derive(Deserialize)]
struct Imported {
    uuids: Vec<String>,
}

impl DockerCompose {
    /// Where the installed module that consumes the catalog takes it (core
    /// decision 0107), if one does.
    pub fn catalog_module(&self) -> Result<Option<crate::api::ModuleAt>, String> {
        for module in self.installed()?.modules.keys() {
            let Some(m) = crate::manifests::read(&self.install, module)? else {
                continue;
            };
            if let Some(c) = m
                .configuration
                .filter(|c| c.consumes == module_manifest::CATALOG)
            {
                return Ok(Some(crate::api::ModuleAt {
                    module: module.clone(),
                    path: c.path,
                }));
            }
        }
        Ok(None)
    }

    /// The installed module that consumes the dashboards, and its manifest.
    fn dashboards_module(&self) -> Result<Option<(String, Manifest)>, String> {
        for module in self.installed()?.modules.keys() {
            let Some(m) = crate::manifests::read(&self.install, module)? else {
                continue;
            };
            if m.configuration
                .as_ref()
                .is_some_and(|c| c.consumes == DASHBOARDS)
            {
                return Ok(Some((module.clone(), m)));
            }
        }
        Ok(None)
    }
}

/// `docker compose run`'s arguments for the module's one-shot.
pub fn run_args(m: &Manifest, release: &Path, backup: &Path) -> Option<Vec<String>> {
    let c = m.configuration.as_ref()?;
    let path = &c.path;
    Some(vec![
        "run".into(),
        "--rm".into(),
        "--no-deps".into(),
        "-T".into(),
        "-v".into(),
        format!("{}:{path}:ro", release.display()),
        "-v".into(),
        format!("{}:{path}-backup", backup.display()),
        "-e".into(),
        format!("QD_CONFIGURATION_PATH={path}"),
        "-e".into(),
        format!("QD_CONFIGURATION_BACKUP={path}-backup"),
        c.service.clone(),
    ])
}

impl DashboardsImporter for DockerCompose {
    fn import(&self, release: &Path, backup: &Path) -> Result<Dashboards, String> {
        let Some((module, m)) = self.dashboards_module()? else {
            return Ok(Dashboards::Skipped);
        };
        std::fs::create_dir_all(backup).map_err(|e| format!("{}: {e}", backup.display()))?;
        if m.secrets.uid != 0 {
            std::os::unix::fs::chown(backup, Some(m.secrets.uid), None)
                .map_err(|e| format!("{}: {e}", backup.display()))?;
        }
        let args = run_args(&m, release, backup).unwrap_or_default();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.run(&module, &args)?;
        let last = out
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        let imported: Imported = serde_json::from_str(last).map_err(|_| {
            format!("{module}: its configuration service did not say what it imported")
        })?;
        Ok(Dashboards::Imported {
            module,
            uuids: imported.uuids,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::command::fake::Fake;
    use crate::paths::Paths;

    const SUPERSET: &str = "name: bi-superset\nversion: 0.2.0\nhealth:\n  oneshot: [superset-init]\n\
        configuration:\n  consumes: dashboards\n  service: superset-config\n  path: /run/qd-configuration\n";

    fn root(name: &str, manifest: Option<&str>) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("agent-dashboards-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let paths = Paths::under(&d);
        let record = serde_json::json!({ "version": "0.1.0", "modules": {
            "bi-superset": { "version": "0.2.0", "images": {} },
            "docs": { "version": "0.1.0", "images": {} } }, "order": ["docs", "bi-superset"] });
        std::fs::create_dir_all(paths.installed_record().parent().unwrap()).unwrap();
        std::fs::write(paths.installed_record(), record.to_string()).unwrap();
        for (module, text) in [
            ("docs", Some("name: docs\nversion: 0.1.0\n")),
            ("bi-superset", manifest),
        ] {
            if let Some(text) = text {
                let dir = paths.install_dir().join(module).join("current");
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("module.yaml"), text).unwrap();
            }
        }
        d
    }

    fn compose(root: &Path, fake: Fake) -> DockerCompose {
        let mut c = DockerCompose::new(&Paths::under(root));
        c.runner = Box::new(fake);
        c
    }

    #[test]
    fn the_consuming_module_s_one_shot_imports_with_the_release_mounted() {
        let r = root("import", Some(SUPERSET));
        let fake = Fake::default().answer(
            "superset-config",
            Ok("imported 3\n{\"uuids\": [\"u1\", \"u2\"]}\n"),
        );
        let c = compose(&r, fake);
        let done = c
            .import(Path::new("/rel/dashboards"), &r.join("backup"))
            .unwrap();
        assert_eq!(
            done,
            Dashboards::Imported {
                module: "bi-superset".into(),
                uuids: vec!["u1".into(), "u2".into()]
            }
        );
        assert!(r.join("backup").is_dir());
    }

    #[test]
    fn the_run_mounts_the_release_read_only_and_the_backup_beside_it() {
        let m = Manifest::parse(SUPERSET).unwrap();
        let args = run_args(&m, Path::new("/rel/dashboards"), Path::new("/b/0.1.0")).unwrap();
        assert_eq!(
            args.join(" "),
            "run --rm --no-deps -T -v /rel/dashboards:/run/qd-configuration:ro \
             -v /b/0.1.0:/run/qd-configuration-backup \
             -e QD_CONFIGURATION_PATH=/run/qd-configuration \
             -e QD_CONFIGURATION_BACKUP=/run/qd-configuration-backup superset-config"
        );
    }

    #[test]
    fn no_module_consumes_them_and_the_step_is_skipped() {
        let r = root("none", Some("name: bi-superset\nversion: 0.2.0\n"));
        let c = compose(&r, Fake::default());
        assert_eq!(
            c.import(Path::new("/rel"), &r.join("b")).unwrap(),
            Dashboards::Skipped
        );
    }

    #[test]
    fn a_one_shot_that_says_nothing_is_an_error() {
        let r = root("silent", Some(SUPERSET));
        let c = compose(&r, Fake::default().answer("superset-config", Ok("done\n")));
        let err = c.import(Path::new("/rel"), &r.join("b")).unwrap_err();
        assert!(err.contains("did not say what it imported"), "{err}");
    }
}
