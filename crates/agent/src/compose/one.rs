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
    /// role. Its fingerprint ([`super::started`]) is forgotten before and
    /// kept once it is up and has not crashed right after.
    pub fn up_one(&self, module: &str) -> Result<(), String> {
        self.up_recreated(module).map(|_| ())
    }

    /// [`Self::up_one`], saying whether anything of `module` runs here.
    pub(super) fn up_recreated(&self, module: &str) -> Result<bool, String> {
        let fingerprint = self.fingerprint(module);
        self.set_started(module, None)?;
        if !self.up_args(module, true)? {
            return Ok(false);
        }
        self.settled(module)?;
        match fingerprint {
            Ok(f) => self.set_started(module, Some(&f))?,
            Err(e) => {
                tracing::warn!(%module, "its fingerprint: {e}; recreated at the next start");
            }
        }
        Ok(true)
    }

    /// `module` brought up as a start does (gap 7 of the update tests): its
    /// containers recreated when what they are created from changed since
    /// their last `up` ([`super::started`]); else left running, or, when
    /// something of it is down, started again without being recreated.
    /// Whether it was recreated.
    pub fn start_one(&self, module: &str) -> Result<bool, String> {
        let t = std::time::Instant::now();
        let ms = || u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX);
        let kept = self.started().get(module).cloned();
        let unchanged =
            matches!((self.fingerprint(module), kept), (Ok(now), Some(kept)) if now == kept);
        if !unchanged {
            let recreated = self.up_recreated(module)?;
            if recreated {
                tracing::info!(
                    %module,
                    step = "recreated",
                    duration_ms = ms(),
                    "recreated: its package, images, settings or secrets changed"
                );
            }
            return Ok(recreated);
        }
        let sick = self.sick(module)?;
        if sick.is_empty() {
            tracing::info!(%module, step = "kept", duration_ms = ms(), "unchanged: left running");
            return Ok(false);
        }
        // Started again, Docker rebuilds each container's hosts file from
        // the names it was created with: after a machine joined or was
        // retired (written in place, not recreated) those are the old ones,
        // the lake's old holder among them (a restore after a lake move
        // left Loki failing on the retired lake machine, 2026-12-14). Down
        // anyway, it is recreated on the names it has now.
        if self.made_with_old_names(module) {
            let recreated = self.up_recreated(module)?;
            tracing::info!(
                %module,
                step = "recreated",
                duration_ms = ms(),
                "recreated: its containers were made with other machines' names than it has now ({})",
                sick.join("; ")
            );
            return Ok(recreated);
        }
        if self.up_args(module, false)? {
            self.settled(module)?;
        }
        tracing::info!(
            %module,
            step = "started",
            duration_ms = ms(),
            "unchanged, started again ({})",
            sick.join("; ")
        );
        Ok(false)
    }

    /// `up --wait` of `module`'s services on the master, recreating its
    /// containers when `recreate`; `false` when none runs here.
    fn up_args(&self, module: &str, recreate: bool) -> Result<bool, String> {
        let on_master = self.on_master(module)?;
        if on_master == super::OnMaster::Only(Vec::new()) {
            tracing::info!(%module, "every service belongs to a machine role: none starts here");
            return Ok(false);
        }
        let wait = self.wait_secs.to_string();
        let mut args = vec!["up", "--detach", "--no-build", "--remove-orphans"];
        // An unchanged module's containers are only started, never
        // recreated: what Compose would still compare and find changed
        // (the other machines' names, `hosts.yml`) reaches them in place.
        args.push(if recreate {
            "--force-recreate"
        } else {
            "--no-recreate"
        });
        args.extend(["--wait", "--wait-timeout", &wait]);
        if let super::OnMaster::Only(services) = &on_master {
            args.extend(services.iter().map(String::as_str));
        }
        self.run(module, &args)
            .map(|_| true)
            .map_err(|e| format!("{module}: {e}"))
    }

    /// After `up --wait`, `module` watched for [`DockerCompose::settle`]: a
    /// container with no healthcheck counts as up as soon as it runs, so
    /// one that crashes and restarts passed the wait. One restarting,
    /// exited (but a one-shot that ended well) or dead fails it at once,
    /// instead of every later module waiting on it (gap 10 of the update
    /// tests).
    fn settled(&self, module: &str) -> Result<(), String> {
        if self.settle.is_zero() {
            return Ok(());
        }
        std::thread::sleep(self.settle);
        let crashed: Vec<String> = self
            .sick(module)?
            .into_iter()
            .filter(|s| {
                [" is restarting", " is exited", " is dead"]
                    .iter()
                    .any(|state| s.contains(state))
            })
            .collect();
        if crashed.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "{module}: right after it started, {}",
                crashed.join("; ")
            ))
        }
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
        crate::routes::sync(&self.routes, &installed, &self.site())?;
        crate::routes::core_internal(&self.install, &self.routes).map(|_| ())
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

impl DockerCompose {
    /// A module's roles from `current/compose.yml` and the `.env` beside
    /// it, with the declared ones that cannot be told and why; a file that
    /// does not read tells no role (logged).
    pub(super) fn derive_roles(
        &self,
        module: &str,
        manifest: &module_manifest::Manifest,
    ) -> (Vec<crate::module_roles::ModuleRole>, Vec<(String, String)>) {
        if manifest.topology.is_none() {
            return (Vec::new(), Vec::new());
        }
        let dir = self.install.join(module);
        let read = |path: std::path::PathBuf| {
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
        };
        match read(dir.join("current/compose.yml")).and_then(|c| Ok((c, read(dir.join(".env"))?))) {
            Ok((compose, env)) => {
                let package = crate::role_files::Dir(dir.join("current"));
                crate::module_roles::derive_all(module, manifest, &compose, &env, &package)
            }
            Err(err) => {
                tracing::warn!(%module, "its roles are not told: {err}");
                let untold = crate::module_roles::declared(manifest)
                    .into_iter()
                    .map(|r| (r, err.clone()))
                    .collect();
                (Vec::new(), untold)
            }
        }
    }
}
