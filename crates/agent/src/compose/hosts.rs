//! Every installed module's `hosts.yml` written from the core's machines
//! ([`crate::module_hosts`]), and taken by the services that run.

use super::{DockerCompose, OnMaster};
use crate::module_hosts::{self, Host};

impl DockerCompose {
    /// Writes each installed module's `hosts.yml` from `hosts`; a module
    /// whose file changed has its running services brought up again
    /// (Compose recreates only those whose settings changed; nothing
    /// stopped is started). A module none of whose services runs here gets
    /// no file. Each module's error, with its name.
    pub fn sync_hosts(&self, hosts: &[Host]) -> Result<Vec<(String, String)>, String> {
        let mut failed = Vec::new();
        for module in self.order()? {
            if let Err(e) = self.sync_hosts_one(&module, hosts) {
                failed.push((module, e));
            }
        }
        Ok(failed)
    }

    fn sync_hosts_one(&self, module: &str, hosts: &[Host]) -> Result<(), String> {
        let on_master = self.on_master(module)?;
        if on_master == OnMaster::Only(Vec::new()) {
            return Ok(());
        }
        let path = self.install.join(module).join("current/compose.yml");
        let compose =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let text = module_hosts::override_text(&compose, &|s| on_master.runs(s), hosts)?;
        if !module_hosts::write(&self.install, module, &text)? {
            return Ok(());
        }
        tracing::info!(%module, "the other machines' names were written");
        self.up_running(module, &on_master)
    }

    /// `module`'s running services that `on_master` keeps brought up again
    /// (Compose recreates only those whose settings changed; nothing
    /// stopped is started).
    pub(super) fn up_running(&self, module: &str, on_master: &OnMaster) -> Result<(), String> {
        let running = self.run(module, &["ps", "--services", "--status", "running"])?;
        let running: Vec<&str> = running
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && on_master.runs(s))
            .collect();
        if running.is_empty() {
            return Ok(());
        }
        let mut args = vec!["up", "--detach", "--no-build", "--no-deps"];
        args.extend(running);
        self.run(module, &args).map(|_| ())
    }
}
