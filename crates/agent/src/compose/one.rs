//! One module at a time, for `qd module add|remove` (decision 0002): brought
//! up or down alone, its health, and every installed module's route
//! written again.

use super::DockerCompose;

impl DockerCompose {
    /// The installed modules in their start order.
    pub fn order(&self) -> Result<Vec<String>, String> {
        Ok(self.read_record()?.map(|r| r.now.order).unwrap_or_default())
    }

    /// `module` up, its containers recreated, waiting for its healthchecks
    /// (decision 0005): only its services that run on the master
    /// ([`super::OnMaster`]), and not at all when every one belongs to a
    /// role.
    pub fn up_one(&self, module: &str) -> Result<(), String> {
        let on_master = self.on_master(module)?;
        if on_master == super::OnMaster::Only(Vec::new()) {
            tracing::info!(%module, "every service belongs to a machine role: none starts here");
            return Ok(());
        }
        let wait = self.wait_secs.to_string();
        let mut args = vec![
            "up",
            "--detach",
            "--no-build",
            "--remove-orphans",
            "--force-recreate",
            "--wait",
            "--wait-timeout",
            &wait,
        ];
        if let super::OnMaster::Only(services) = &on_master {
            args.extend(services.iter().map(String::as_str));
        }
        self.run(module, &args)
            .map(|_| ())
            .map_err(|e| format!("{module}: {e}"))
    }

    /// `module`'s containers on the master restarted, as they are: what
    /// each read at its start (its copy of the machine certificate) is read
    /// again. Nothing when it is not installed or nothing of it runs here.
    pub fn restart_one(&self, module: &str) -> Result<bool, String> {
        if !self.order()?.iter().any(|m| m == module) || self.none_here(module) {
            return Ok(false);
        }
        let mut args = vec!["restart"];
        let on_master = self.on_master(module)?;
        if let super::OnMaster::Only(services) = &on_master {
            args.extend(services.iter().map(String::as_str));
        }
        self.run(module, &args)
            .map(|_| true)
            .map_err(|e| format!("{module}: {e}"))
    }

    /// `module` down, its volumes kept (nothing to do when none of its
    /// services runs here).
    pub fn down_one(&self, module: &str) -> Result<(), String> {
        if self.none_here(module) {
            return Ok(());
        }
        self.run(module, &["down", "--remove-orphans"])
            .map(|_| ())
            .map_err(|e| format!("{module}: {e}"))
    }

    /// `module`'s health: its containers' healthchecks and its manifest's.
    pub fn healthy_one(&self, module: &str) -> Result<(), String> {
        let sick = self.sick(module)?;
        if sick.is_empty() {
            Ok(())
        } else {
            Err(sick.join("; "))
        }
    }

    /// Every installed module's route written from its manifest, the
    /// others' removed ([`crate::routes::sync`]).
    pub fn sync_routes(&self) -> Result<(), String> {
        let installed = self.installed_manifests()?;
        crate::routes::sync(&self.routes, &installed, &self.site())
    }

    /// The installed modules and their manifests, in their order.
    fn installed_manifests(
        &self,
    ) -> Result<Vec<(String, Option<module_manifest::Manifest>)>, String> {
        self.order()?
            .into_iter()
            .map(|m| {
                let manifest = crate::manifests::read(&self.install, &m)?;
                Ok((m, manifest))
            })
            .collect()
    }

    /// The routes `via: gate`, from the core's machines
    /// ([`crate::gate_routes::sync`]): each module's error with its name.
    /// `None` when no installed module has one, and nothing was asked.
    pub fn sync_gate_routes(
        &self,
        gates: &dyn Fn(&str) -> Result<crate::gate_routes::Gates, String>,
    ) -> Result<Option<Vec<(String, String)>>, String> {
        let installed = self.installed_manifests()?;
        let any = installed
            .iter()
            .any(|(_, m)| m.as_ref().is_some_and(crate::gate_routes::via_gate));
        Ok(any.then(|| crate::gate_routes::sync(&self.routes, &installed, gates, &self.site())))
    }

    /// The installation's names for the route files, from the core's
    /// `.env` ([`crate::route_site`]).
    fn site(&self) -> Result<crate::route_site::Site, String> {
        crate::route_site::Site::read(&self.install.join("core/.env"))
    }
}
