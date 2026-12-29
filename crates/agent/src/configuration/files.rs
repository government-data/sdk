//! The configuration's files on the installation (decision 0024, point 6)
//! and the real [`ConfigHost`]:
//!
//! - `/etc/government-data/configuration.yaml`: `repository: owner/name`, the
//!   one this installation takes (`qd config init`);
//! - `/var/lib/government-data/configuration/`: `state.json`,
//!   `packages/<version>-<sha256>.tar.gz` (the last three kept) and
//!   `releases/<version>/` (the archive unpacked, the dashboards' module
//!   reads it).

use std::path::{Path, PathBuf};

use semver::Version;
use serde::Deserialize;

use super::state::{ConfigState, Dashboards};
use super::{archive, ConfigHost};
use crate::api::configuration::{Answer, Overview, Submission};
use crate::api::UpdaterApi;
use crate::paths::Paths;

/// How many packages are kept.
const KEEP: usize = 3;

/// The files of the configuration, under an installation's paths.
#[derive(Debug, Clone)]
pub struct ConfigFiles {
    dir: PathBuf,
    config: PathBuf,
    updater_state: PathBuf,
    installed: PathBuf,
}

#[derive(Deserialize)]
struct ConfigurationYaml {
    repository: String,
}

impl ConfigFiles {
    pub fn new(paths: &Paths) -> Self {
        Self {
            dir: paths.configuration_dir(),
            config: paths.configuration_file(),
            updater_state: paths.state_file(),
            installed: paths.installed_record(),
        }
    }

    pub fn state_file(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    pub(crate) fn package(&self, version: &str, sha256: &str) -> PathBuf {
        self.dir
            .join("packages")
            .join(format!("{version}-{sha256}.tar.gz"))
    }

    /// Where a seed's folder for the config kit's container is made.
    pub fn seed_dir(&self) -> PathBuf {
        self.dir.join("seed")
    }

    /// Where the release's files are unpacked.
    pub fn release_dir(&self, version: &str) -> PathBuf {
        self.dir.join("releases").join(version)
    }

    /// Where the dashboards the release overwrites are exported first.
    pub fn backup_dir(&self, version: &str) -> PathBuf {
        self.dir.join("backups").join(version)
    }

    /// The repository configured; `None` before `qd config init`.
    pub fn repository(&self) -> Result<Option<String>, String> {
        match std::fs::read_to_string(&self.config) {
            Ok(text) => serde_saphyr::from_str::<ConfigurationYaml>(&text)
                .map(|c| Some(c.repository))
                .map_err(|e| format!("{}: {e}", self.config.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", self.config.display())),
        }
    }

    /// `qd config init`: writes the repository; another one only with
    /// `replace`. The previous one, if it changed.
    pub fn init(&self, repository: &str, replace: bool) -> Result<Option<String>, String> {
        let valid = repository.split_once('/').is_some_and(|(o, n)| {
            let ok = |s: &str| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            };
            ok(o) && ok(n)
        });
        if !valid {
            return Err(format!("{repository:?} is not owner/name"));
        }
        let before = self.repository()?;
        match &before {
            Some(r) if r == repository => return Ok(None),
            Some(r) if !replace => {
                return Err(format!(
                "this installation takes {r}; `qd config init {repository} --replace` changes it"
            ))
            }
            _ => {}
        }
        let text = format!(
            "# The repository whose configuration releases this installation\n\
             # takes (decision 0024). Written by `qd config init`.\n\
             repository: {repository}\n"
        );
        write_whole(&self.config, text.as_bytes())?;
        Ok(before)
    }

    fn engine_idle(&self) -> Result<bool, String> {
        use updater::state::{Phase, State};
        Ok(match State::load(&self.updater_state)? {
            None => true,
            Some(s) => matches!(s.phase, Phase::Idle | Phase::Prepared { .. }),
        })
    }

    fn installed_platform(&self) -> Result<Version, String> {
        #[derive(Deserialize)]
        struct Record {
            version: String,
        }
        let what = |e: &dyn std::fmt::Display| format!("{}: {e}", self.installed.display());
        let bytes = std::fs::read(&self.installed).map_err(|e| what(&e))?;
        let r: Record = serde_json::from_slice(&bytes).map_err(|e| what(&e))?;
        Version::parse(&r.version).map_err(|e| what(&e))
    }

    fn keep(&self, version: &str, sha256: &str, bytes: &[u8]) -> Result<(), String> {
        let package = self.package(version, sha256);
        if std::fs::read(&package).ok().as_deref() != Some(bytes) {
            write_whole(&package, bytes)?;
        }
        let dir = self.release_dir(version);
        let fresh = self.dir.join("releases").join(format!("{version}.new"));
        let _ = std::fs::remove_dir_all(&fresh);
        for (path, body) in archive::members(bytes)? {
            let file = fresh.join(&path);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(&file, body).map_err(|e| format!("{}: {e}", file.display()))?;
        }
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::rename(&fresh, &dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        self.prune()
    }

    /// The newest [`KEEP`] packages kept, by time written.
    fn prune(&self) -> Result<(), String> {
        let dir = self.dir.join("packages");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(());
        };
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        files.sort();
        let extra = files.len().saturating_sub(KEEP);
        for (_, old) in files.into_iter().take(extra) {
            let _ = std::fs::remove_file(old);
        }
        Ok(())
    }

    fn kept(&self, version: &str, sha256: &str) -> Result<Vec<u8>, String> {
        let package = self.package(version, sha256);
        std::fs::read(&package).map_err(|e| format!("{}: {e}", package.display()))
    }
}

/// `dir` readable by the module that imports it, whatever the agent's
/// umask: folders 0755, files 0644 (the release's dashboards carry no
/// secret; the folders above stay the agent's).
fn readable(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let set = |p: &Path, mode: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
            .map_err(|e| format!("{}: {e}", p.display()))
    };
    set(dir, 0o755)?;
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.is_dir() {
            readable(&path)?;
        } else if meta.is_file() {
            set(&path, 0o644)?;
        }
    }
    Ok(())
}

/// Written whole: a new file renamed over the old one.
fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let what = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(what)?;
    }
    let tmp = path.with_extension("new");
    std::fs::write(&tmp, bytes).map_err(what)?;
    std::fs::rename(&tmp, path).map_err(what)
}

/// What imports the release's dashboards (decision 0024, point 14): the
/// module that provides them, run by Docker Compose.
pub trait DashboardsImporter {
    fn import(&self, release_dir: &Path, backup_dir: &Path) -> Result<Dashboards, String>;
}

/// No module provides `dashboards`: the step is skipped.
#[derive(Debug, Clone, Copy)]
pub struct NoDashboards;

impl DashboardsImporter for NoDashboards {
    fn import(&self, _release: &Path, _backup: &Path) -> Result<Dashboards, String> {
        Ok(Dashboards::Skipped)
    }
}

/// The real host: the files here, the catalog's module (the one that
/// consumes `catalog`, over its internal route), and the dashboards'
/// module.
pub struct AgentConfigHost<'a> {
    pub files: ConfigFiles,
    pub api: &'a UpdaterApi,
    /// Where the catalog is taken; none: no installed module consumes it.
    pub catalog: Option<crate::api::ModuleAt>,
    pub dashboards: &'a dyn DashboardsImporter,
}

impl AgentConfigHost<'_> {
    fn catalog(&self) -> Result<&crate::api::ModuleAt, String> {
        self.catalog
            .as_ref()
            .ok_or_else(|| "no installed module consumes the configuration's catalog".to_string())
    }
}

impl std::fmt::Debug for AgentConfigHost<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentConfigHost")
            .field("files", &self.files)
            .finish_non_exhaustive()
    }
}

impl ConfigHost for AgentConfigHost<'_> {
    fn engine_idle(&self) -> Result<bool, String> {
        self.files.engine_idle()
    }
    fn installed_platform(&self) -> Result<Version, String> {
        self.files.installed_platform()
    }
    fn repository(&self) -> Result<Option<String>, String> {
        self.files.repository()
    }
    fn load(&self) -> Result<ConfigState, String> {
        ConfigState::load(&self.files.state_file())
    }
    fn save(&self, state: &ConfigState) -> Result<(), String> {
        state.save(&self.files.state_file())
    }
    fn keep(&self, version: &str, sha256: &str, bytes: &[u8]) -> Result<(), String> {
        self.files.keep(version, sha256, bytes)
    }
    fn kept(&self, version: &str, sha256: &str) -> Result<Vec<u8>, String> {
        self.files.kept(version, sha256)
    }
    fn submit(&self, submission: &Submission) -> Result<Answer, String> {
        self.api.put_configuration(self.catalog()?, submission)
    }
    fn overview(&self) -> Result<Overview, String> {
        self.api.configuration(self.catalog()?)
    }
    fn import_dashboards(&self, version: &str) -> Result<Dashboards, String> {
        let release = self.files.release_dir(version).join("dashboards");
        if !release.is_dir() {
            return Ok(Dashboards::Skipped);
        }
        readable(&release)?;
        self.dashboards
            .import(&release, &self.files.backup_dir(version))
    }
    fn report_dashboards(&self, version: &str, sha256: &str, d: &Dashboards) -> Result<(), String> {
        self.api
            .put_configuration_dashboards(self.catalog()?, version, sha256, d)
    }
}

/// Runs `f` with the real host and `api`.
pub fn with_api<T>(
    paths: &Paths,
    api: &UpdaterApi,
    f: impl FnOnce(&dyn ConfigHost) -> Result<T, String>,
) -> Result<T, String> {
    let compose = crate::compose::DockerCompose::new(paths);
    let host = AgentConfigHost {
        files: ConfigFiles::new(paths),
        api,
        catalog: compose.catalog_module()?,
        dashboards: &compose,
    };
    f(&host)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_dashboards_are_made_readable_whatever_the_umask() {
        let d = std::env::temp_dir().join(format!("agent-readable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("charts")).unwrap();
        std::fs::write(d.join("charts/a.yaml"), "a").unwrap();
        for (p, m) in [
            (d.join("charts/a.yaml"), 0o600),
            (d.join("charts"), 0o700),
            (d.clone(), 0o700),
        ] {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        }
        super::readable(&d).unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&d), 0o755);
        assert_eq!(mode(&d.join("charts")), 0o755);
        assert_eq!(mode(&d.join("charts/a.yaml")), 0o644);
        std::fs::remove_dir_all(d).unwrap();
    }
}
