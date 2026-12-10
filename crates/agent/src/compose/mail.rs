//! Every installed module that asks for Settings → Mail
//! (`settings: [mail]`) given Settings → Mail ([`crate::module_mail`]),
//! and taken by the services that run.

use module_manifest::MAIL;

use super::{DockerCompose, OnMaster};
use crate::module_mail::{self, ModuleMail};

impl DockerCompose {
    /// Writes the mail (none: takes it away) into each installed module
    /// that asks for it; a module whose `.env` or password changed has its
    /// running services brought up again. Each module's error, with its
    /// name.
    pub fn sync_mail(&self, mail: Option<&ModuleMail>) -> Result<Vec<(String, String)>, String> {
        let mut failed = Vec::new();
        for module in self.order()? {
            if let Err(e) = self.sync_mail_one(&module, mail) {
                failed.push((module, e));
            }
        }
        Ok(failed)
    }

    fn sync_mail_one(&self, module: &str, mail: Option<&ModuleMail>) -> Result<(), String> {
        let Some(manifest) = crate::manifests::read(&self.install, module)? else {
            return Ok(());
        };
        if !manifest.wants(MAIL) {
            return Ok(());
        }
        let on_master = self.on_master(module)?;
        if on_master == OnMaster::Only(Vec::new()) {
            return Ok(());
        }
        let secrets = self.install.join(module).join("secrets");
        let lines = match mail {
            Some(m) => module_mail::env_lines(m, &secrets.join(module_mail::PASSWORD_FILE))?,
            None => Vec::new(),
        };
        let before = self.fingerprint(module).ok();
        // The password first: the .env's revision then names a file in place.
        let password = mail.map(|m| m.password.as_str());
        let changed = module_mail::write_password(&secrets, password, manifest.secrets.uid)?;
        let env = self.install.join(module).join(".env");
        let changed = module_mail::write_env(&env, &lines)? || changed;
        if !changed {
            return Ok(());
        }
        tracing::info!(%module, mail = mail.is_some(), "the mail settings were written");
        self.up_running(module, &on_master)?;
        self.follow_started(module, before)
    }
}
