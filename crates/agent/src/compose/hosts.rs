//! Every installed module's `hosts.yml` written from the core's machines
//! ([`crate::module_hosts`]), and the names taken by the running
//! containers in place: no container is recreated for a machine that joined
//! or was retired (load test 2026-12-09, finding 7).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::{DockerCompose, OnMaster};
use crate::command::Cmd;
use crate::module_hosts::{self, Host};

/// A module's names to put in its running containers.
struct Wanted {
    module: String,
    on_master: OnMaster,
    /// The services that get the names (their own network namespace).
    services: Vec<String>,
    entries: Vec<(String, String)>,
    /// The names the file had before this round wrote it.
    before: BTreeSet<String>,
    /// Whether `hosts.yml` changed in this round.
    changed: bool,
}

/// A running container of an installed module.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Running {
    id: String,
    project: String,
    service: String,
}

impl DockerCompose {
    /// Writes each installed module's `hosts.yml` from `hosts`, then the
    /// same names into the hosts file of each running container that gets
    /// them, in place, through the helper image (the agent's file system
    /// is read-only there): a container is not recreated, and Trino's
    /// coordinator keeps its queries. A container whose file already
    /// resolves them is not touched; one Docker started again (its file
    /// rebuilt from what it was created with) is written again here, a
    /// round later. When the names cannot be written in place (no helper
    /// image, Docker refused), a module whose file changed has its running
    /// services brought up again, as before (Compose recreates those whose
    /// settings changed), with the services sharing their network. A
    /// module none of whose services runs here gets no file. Each module's
    /// error, with its name.
    pub fn sync_hosts(&self, hosts: &[Host]) -> Result<Vec<(String, String)>, String> {
        let mut failed = Vec::new();
        let mut wanted = Vec::new();
        for module in self.order()? {
            match self.write_hosts_one(&module, hosts) {
                Ok(Some(w)) => wanted.push(w),
                Ok(None) => {}
                Err(e) => failed.push((module, e)),
            }
        }
        if wanted.is_empty() {
            return Ok(failed);
        }
        let running = self.running_containers();
        for w in wanted {
            if w.changed {
                self.recreate_stopped(&w, running.as_ref().ok());
            }
            let live = match (&running, &self.helper) {
                (Ok(running), Some(helper)) => self.names_in_place(&w, running, helper),
                (Err(e), _) => Err(e.clone()),
                (_, None) => Err("no helper image to write them with".into()),
            };
            match live {
                Ok(()) => {}
                Err(e) if w.changed => {
                    tracing::warn!(
                        module = %w.module,
                        "the other machines' names could not be written into its running \
                         containers ({e}): its running services are brought up again"
                    );
                    if let Err(e) = self.up_running(&w.module, &w.on_master) {
                        failed.push((w.module.clone(), e));
                    }
                }
                Err(e) => failed.push((w.module.clone(), e)),
            }
            // A container Docker keeps starting again takes back, at each
            // start, the names it was created with: written in place they
            // never last. One that keeps failing on old names is recreated.
            if self.restarting(&w.module) && self.made_with_old_names(&w.module) {
                tracing::warn!(
                    module = %w.module,
                    "a container of it keeps restarting on other machines' names than it has \
                     now: it is recreated"
                );
                if let Err(e) = self.up_recreated(&w.module) {
                    failed.push((w.module.clone(), e));
                }
            }
        }
        Ok(failed)
    }

    /// Whether a container of `module` is restarting.
    fn restarting(&self, module: &str) -> bool {
        let project = format!("label=com.docker.compose.project={module}");
        self.runner
            .run(&Cmd::new(
                "docker",
                [
                    "ps",
                    "--quiet",
                    "--filter",
                    project.as_str(),
                    "--filter",
                    "status=restarting",
                ],
            ))
            .is_ok_and(|out| !out.trim().is_empty())
    }

    /// Whether a container of `module` (any state) that gets the other
    /// machines' names was created without every one `hosts.yml` gives now:
    /// Docker rebuilds its hosts file from those at each start. `false` when
    /// it has no usable `hosts.yml` or Docker cannot say.
    pub(crate) fn made_with_old_names(&self, module: &str) -> bool {
        if !module_hosts::fits(&self.install, module) {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(module_hosts::path(&self.install, module)) else {
            return false;
        };
        let wanted = module_hosts::pairs_in(&text);
        let Ok(on_master) = self.on_master(module) else {
            return false;
        };
        let path = self.install.join(module).join("current/compose.yml");
        let Ok(compose) = std::fs::read_to_string(&path) else {
            return false;
        };
        let Ok(services) = module_hosts::services(&compose, &|s| on_master.runs(s)) else {
            return false;
        };
        let project = format!("label=com.docker.compose.project={module}");
        let Ok(listed) = self.runner.run(&Cmd::new(
            "docker",
            [
                "ps",
                "--all",
                "--filter",
                project.as_str(),
                "--format",
                "{{.ID}}\t{{.Label \"com.docker.compose.service\"}}",
            ],
        )) else {
            return false;
        };
        let ids: Vec<&str> = listed
            .lines()
            .filter_map(|l| l.trim().split_once('\t'))
            .filter(|(id, service)| !id.is_empty() && services.iter().any(|s| s == service))
            .map(|(id, _)| id)
            .collect();
        if ids.is_empty() {
            return false;
        }
        let mut args = vec!["inspect", "--format", "{{json .HostConfig.ExtraHosts}}"];
        args.extend(ids);
        let Ok(out) = self.runner.run(&Cmd::new("docker", args)) else {
            return false;
        };
        out.lines().filter(|l| !l.trim().is_empty()).any(|l| {
            let made: BTreeSet<String> = serde_json::from_str::<Option<Vec<String>>>(l.trim())
                .ok()
                .flatten()
                .unwrap_or_default()
                .iter()
                .map(|e| module_hosts::pair(e))
                .collect();
            !wanted.is_subset(&made)
        })
    }

    /// A module whose names changed with a container of it not running
    /// (stopped by an update, a one-shot service): Docker would start that
    /// container again on the names it was created with (the lake's old
    /// holder after a restore put the lake back on its copy), so the module
    /// is recreated by its next start, which reads `hosts.yml`.
    fn recreate_stopped(&self, w: &Wanted, running: Option<&Vec<Running>>) {
        let stopped = running.is_none_or(|running| {
            w.services.iter().any(|service| {
                !running
                    .iter()
                    .any(|r| r.project == w.module && &r.service == service)
            })
        });
        if !stopped || !self.started().contains_key(&w.module) {
            return;
        }
        match self.set_started(&w.module, None) {
            Ok(()) => tracing::info!(
                module = %w.module,
                "the other machines' names changed while a container of it is not running: \
                 it is recreated by its next start"
            ),
            Err(e) => tracing::warn!(module = %w.module, "its next start may keep old names: {e}"),
        }
    }

    /// `module`'s `hosts.yml` written when it differs; what its running
    /// containers should then resolve, `None` when nothing of it runs here.
    fn write_hosts_one(&self, module: &str, hosts: &[Host]) -> Result<Option<Wanted>, String> {
        let on_master = self.on_master(module)?;
        if on_master == OnMaster::Only(Vec::new()) {
            return Ok(None);
        }
        let path = self.install.join(module).join("current/compose.yml");
        let compose =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let runs = |s: &str| on_master.runs(s);
        let text = module_hosts::override_text(&compose, &runs, hosts)?;
        let before = std::fs::read_to_string(module_hosts::path(&self.install, module))
            .map(|t| module_hosts::names_in(&t))
            .unwrap_or_default();
        let changed = module_hosts::write(&self.install, module, &text)?;
        if changed {
            tracing::info!(%module, "the other machines' names were written");
        }
        Ok(Some(Wanted {
            module: module.to_string(),
            services: module_hosts::services(&compose, &runs)?,
            on_master,
            entries: module_hosts::entries(hosts),
            before,
            changed,
        }))
    }

    /// Every running container with a Compose project, by its labels.
    fn running_containers(&self) -> Result<Vec<Running>, String> {
        let out = self.runner.run(&Cmd::new(
            "docker",
            [
                "ps",
                "--filter",
                "label=com.docker.compose.project",
                "--format",
                "{{.ID}}\t{{.Label \"com.docker.compose.project\"}}\t\
                 {{.Label \"com.docker.compose.service\"}}",
            ],
        ))?;
        Ok(out
            .lines()
            .filter_map(|l| {
                let mut f = l.trim().split('\t');
                Some(Running {
                    id: f.next()?.to_string(),
                    project: f.next()?.to_string(),
                    service: f.next()?.to_string(),
                })
            })
            .filter(|r| !r.id.is_empty())
            .collect())
    }

    /// The names of `w` written into the hosts file of each of its running
    /// containers that does not resolve them so.
    fn names_in_place(&self, w: &Wanted, running: &[Running], helper: &str) -> Result<(), String> {
        let ours: Vec<&Running> = running
            .iter()
            .filter(|r| r.project == w.module && w.services.contains(&r.service))
            .collect();
        if ours.is_empty() {
            return Ok(());
        }
        let mut args = vec!["inspect", "--format", "{{.Id}}\t{{.HostsPath}}"];
        args.extend(ours.iter().map(|r| r.id.as_str()));
        let out = self.runner.run(&Cmd::new("docker", args))?;
        let files: BTreeMap<&str, PathBuf> = out
            .lines()
            .filter_map(|l| l.trim().split_once('\t'))
            .filter(|(_, p)| !p.is_empty())
            .map(|(id, p)| (id, PathBuf::from(p)))
            .collect();
        for r in ours {
            let Some(file) = files
                .iter()
                .find(|(id, _)| id.starts_with(r.id.as_str()))
                .map(|(_, f)| f)
            else {
                return Err(format!("{}: Docker named no hosts file", r.service));
            };
            let current = std::fs::read_to_string(file)
                .map_err(|e| format!("{}: {}: {e}", r.service, file.display()))?;
            let Some(text) = module_hosts::patched(&current, &w.entries, &w.before) else {
                continue;
            };
            self.write_in_place(file, &text, helper)
                .map_err(|e| format!("{}: {e}", r.service))?;
            tracing::info!(
                module = %w.module,
                service = %r.service,
                names = w.entries.len(),
                "the other machines' names written into its running container (not recreated)"
            );
        }
        Ok(())
    }

    /// `text` written over `file` in place (the same file, so the
    /// container's bind mount sees it): `tee` of the helper image with the
    /// file mounted, no network.
    fn write_in_place(
        &self,
        file: &std::path::Path,
        text: &str,
        helper: &str,
    ) -> Result<(), String> {
        let input = self.record.with_file_name("hosts.input");
        super::write_whole(&input, text.as_bytes(), 0o600)?;
        let mount = format!("type=bind,source={},target=/qd-hosts", file.display());
        let done = self.runner.run(
            &Cmd::new(
                "docker",
                [
                    "run",
                    "--rm",
                    "--interactive",
                    "--network",
                    "none",
                    "--user",
                    "0:0",
                    "--mount",
                    mount.as_str(),
                    "--entrypoint",
                    "tee",
                    helper,
                    "/qd-hosts",
                ],
            )
            .stdin(&input),
        );
        let _ = std::fs::remove_file(&input);
        done.map(|_| ())
    }

    /// `module`'s running services that `on_master` keeps brought up again
    /// (Compose recreates only those whose settings changed; nothing
    /// stopped is started), with every service of the master that shares
    /// the network namespace of one of them (`network_mode: service:…`):
    /// a container recreated alone would leave it in the old one's network
    /// (load test finding 11).
    pub(super) fn up_running(&self, module: &str, on_master: &OnMaster) -> Result<(), String> {
        let running = self.run(module, &["ps", "--services", "--status", "running"])?;
        let mut running: Vec<String> = running
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && on_master.runs(s))
            .map(str::to_string)
            .collect();
        if running.is_empty() {
            return Ok(());
        }
        let path = self.install.join(module).join("current/compose.yml");
        if let Ok(compose) = std::fs::read_to_string(&path) {
            let named: Vec<&str> = running.iter().map(String::as_str).collect();
            let sharing = module_hosts::sharing(&compose, &named)?;
            for s in sharing {
                if on_master.runs(&s) && !running.contains(&s) {
                    running.push(s);
                }
            }
        }
        let mut args = vec!["up", "--detach", "--no-build", "--no-deps"];
        args.extend(running.iter().map(String::as_str));
        self.run(module, &args).map(|_| ())
    }
}
