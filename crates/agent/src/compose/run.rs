//! The `Compose` trait of the host on [`DockerCompose`]: each module
//! brought up in its order, waiting for its healthchecks, stopped, and its
//! health.

use module_manifest::Manifest;
use updater::engine::Installed;
use updater::state::Modules;

use super::{DockerCompose, Record};
use crate::module_events::ModuleEvents;
use crate::module_roles::ModuleRole;

impl DockerCompose {
    fn record_or_error(&self) -> Result<Record, String> {
        self.read_record()?.ok_or_else(|| {
            format!(
                "no platform version is recorded in {}",
                self.record.display()
            )
        })
    }
}

impl crate::host::Compose for DockerCompose {
    fn put_version(
        &self,
        version: &str,
        modules: &Modules,
        order: &[String],
    ) -> Result<(), String> {
        DockerCompose::put_version(self, version, modules, order)
    }

    /// The modules the version no longer has go down (their volumes kept),
    /// last started first; then each module comes up in its order. A module
    /// whose package, images, `.env` or secrets changed since its
    /// containers were created is recreated (decision 0005: an unchanged
    /// container would keep the replaced version's bind-mounted files),
    /// waiting for its healthchecks; an unchanged one keeps running, or is
    /// started again when something of it is down ([`super::started`]).
    /// Going back recreates only the modules that came up with the new
    /// version. Then each module's route is written from its manifest and
    /// the routes of modules no longer there removed.
    fn start_module(&self, module: &str) -> Result<(), String> {
        self.start_one(module)
            .map(|_| ())
            .map_err(|e| self.failed(module, e))
    }

    fn start(&self) -> Result<(), String> {
        let r = self.record_or_error()?;
        for module in r.stopping.iter().rev() {
            if self.install.join(module).join("current").exists() && !self.none_here(module) {
                self.run(module, &["down", "--remove-orphans"])?;
                self.set_started(module, None)?;
            }
        }
        let mut recreated = Vec::new();
        for module in &r.now.order {
            match self.start_one(module) {
                Ok(true) => recreated.push(module.as_str()),
                Ok(false) => {}
                Err(e) => return Err(self.failed(module, e)),
            }
        }
        tracing::info!(
            version = %r.now.version,
            recreated = %recreated.join(","),
            "{} of {} modules recreated",
            recreated.len(),
            r.now.order.len()
        );
        self.sync_routes()
    }

    /// Every module stopped, last started first (to restore the database
    /// with nothing connected).
    fn stop(&self) -> Result<(), String> {
        let Some(r) = self.read_record()? else {
            return Ok(());
        };
        for module in r.now.order.iter().rev().filter(|m| !self.none_here(m)) {
            self.run(module, &["stop"])
                .map_err(|e| format!("{module}: {e}"))?;
        }
        Ok(())
    }

    fn installed(&self) -> Result<Installed, String> {
        DockerCompose::installed(self)
    }

    fn take_failure_logs(&self) -> Vec<String> {
        DockerCompose::take_failure_logs(self)
    }

    /// The module's `module.yaml`, where its package was put.
    fn manifest(&self, module: &str) -> Result<Option<Manifest>, String> {
        crate::manifests::read(&self.install, module)
    }

    /// From `current/compose.yml` and the `.env` beside it; a file that
    /// does not read tells no role (logged).
    fn roles(&self, module: &str, manifest: &Manifest) -> Vec<ModuleRole> {
        if manifest.topology.is_none() {
            return Vec::new();
        }
        let dir = self.install.join(module);
        let read = |path: std::path::PathBuf| {
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
        };
        match read(dir.join("current/compose.yml")).and_then(|c| Ok((c, read(dir.join(".env"))?))) {
            Ok((compose, env)) => {
                let package = crate::role_files::Dir(dir.join("current"));
                crate::module_roles::derive(module, manifest, &compose, &env, &package)
            }
            Err(err) => {
                tracing::warn!(%module, "its roles are not told: {err}");
                Vec::new()
            }
        }
    }

    /// From the package put in `current/`.
    fn events(&self, module: &str, manifest: &Manifest) -> Option<ModuleEvents> {
        let package = crate::role_files::Dir(self.install.join(module).join("current"));
        crate::module_events::derive(module, manifest, &package)
    }

    fn menu_icon(&self, module: &str, manifest: &Manifest) -> Option<String> {
        let package = crate::role_files::Dir(self.install.join(module).join("current"));
        crate::menu_icon::read(module, manifest, &package)
    }

    /// Every module's health: its containers' Compose healthchecks, the
    /// floor, then what its manifest's `health` adds.
    /// Healthy, or what is not; while every container that is not is only
    /// `starting` (its healthcheck's start period), looked at again for up
    /// to [`STARTING_WITHIN`]: a module that starts slowly is not sick.
    fn modules_healthy(&self) -> Result<(), String> {
        let r = self.record_or_error()?;
        let mut waited = std::time::Duration::ZERO;
        loop {
            let mut sick = Vec::new();
            let mut whose = Vec::new();
            for module in &r.now.order {
                let of = self.sick(module)?;
                if !of.is_empty() {
                    whose.push(module);
                }
                sick.extend(of);
            }
            if sick.is_empty() {
                return Ok(());
            }
            let starting = sick.iter().all(|s| s.ends_with(", starting"));
            if !starting || waited >= STARTING_WITHIN {
                for module in whose {
                    self.keep_failure_logs(module);
                }
                return Err(sick.join("; "));
            }
            std::thread::sleep(STARTING_EVERY);
            waited += STARTING_EVERY;
        }
    }
}

impl DockerCompose {
    /// `module` did not start: its failing containers' last lines kept,
    /// and the error naming them when it does not.
    fn failed(&self, module: &str, e: String) -> String {
        let sick = self.keep_failure_logs(module);
        let unnamed: Vec<&String> = sick
            .iter()
            .filter(|s| {
                let name = s.split(' ').next().unwrap_or_default();
                !e.contains(name)
            })
            .collect();
        tracing::warn!(%module, cause = %e, "the module did not start");
        if unnamed.is_empty() {
            e
        } else {
            let names: Vec<&str> = unnamed.iter().map(|s| s.as_str()).collect();
            format!("{e} ({})", names.join("; "))
        }
    }
}

/// How long containers that are only `starting` are waited for.
const STARTING_WITHIN: std::time::Duration = std::time::Duration::from_secs(300);
/// How often they are looked at meanwhile.
const STARTING_EVERY: std::time::Duration = std::time::Duration::from_secs(5);
