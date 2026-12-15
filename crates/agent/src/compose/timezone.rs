//! Every installed module that asks for the platform's time zone
//! (`settings: [timezone]`) given it ([`crate::module_timezone`]), and
//! taken by the services that run.

use module_manifest::TIMEZONE;

use super::{DockerCompose, OnMaster};
use crate::module_timezone;

impl DockerCompose {
    /// Writes `timezone` into each installed module that asks for it; a
    /// module whose `.env` changed has its running services brought up
    /// again. Each module's error, with its name.
    pub fn sync_timezone(&self, timezone: &str) -> Result<Vec<(String, String)>, String> {
        let mut failed = Vec::new();
        for module in self.order()? {
            if let Err(e) = self.sync_timezone_one(&module, timezone) {
                failed.push((module, e));
            }
        }
        Ok(failed)
    }

    fn sync_timezone_one(&self, module: &str, timezone: &str) -> Result<(), String> {
        let Some(manifest) = crate::manifests::read(&self.install, module)? else {
            return Ok(());
        };
        if !manifest.wants(TIMEZONE) {
            return Ok(());
        }
        let on_master = self.on_master(module)?;
        if on_master == OnMaster::Only(Vec::new()) {
            return Ok(());
        }
        let before = self.fingerprint(module).ok();
        let env = self.install.join(module).join(".env");
        if !module_timezone::write_env(&env, timezone)? {
            return Ok(());
        }
        tracing::info!(%module, %timezone, "the platform's time zone was written");
        self.up_running(module, &on_master)?;
        self.follow_started(module, before)
    }
}
