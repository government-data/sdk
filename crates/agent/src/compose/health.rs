//! A module's health: the floor, its containers' Compose healthchecks, and
//! what its manifest's `health` adds (decision 0002), as
//! `tools/verify/compose.sh` and `tools/verify/module-data.sh` verified:
//!
//! - every module has containers, each `running` and, with a healthcheck,
//!   `healthy` (`ps --all --format json`), but for a service of
//!   `health.oneshot` whose container `exited` with code 0;
//! - each service `health.services` names has a container;
//! - each of `health.checks` succeeds: `exec -T <service> <command>`, ended
//!   by `timeout` after its `timeout_secs`.
//!
//! Only the services that run on the master count ([`super::OnMaster`]): a
//! module whose every service belongs to a machine role is healthy here,
//! and `health` entries naming a role's service are its machines' concern.

use module_manifest::Health;
use serde::Deserialize;

use super::DockerCompose;
use crate::command::Cmd;

/// One container as `docker compose ps --all --format json` says it.
#[derive(Debug, Deserialize)]
pub(super) struct Container {
    /// The container's name (`core-postgres-1`).
    #[serde(rename = "Name", default)]
    pub(super) name: String,
    #[serde(rename = "Service", default)]
    pub(super) service: String,
    #[serde(rename = "State", default)]
    pub(super) state: String,
    #[serde(rename = "Health", default)]
    pub(super) health: String,
    #[serde(rename = "ExitCode", default)]
    pub(super) exit_code: i64,
}

impl Container {
    /// A one-shot service's container that ended well (decision 0002).
    pub(super) fn done(&self, oneshot: &[String]) -> bool {
        self.state == "exited" && self.exit_code == 0 && oneshot.contains(&self.service)
    }
}

/// The containers of `ps --format json`: one object per line (as Compose
/// 2.21 and later print them), or one array (as earlier ones did).
pub(super) fn containers(output: &str) -> Result<Vec<Container>, String> {
    let output = output.trim();
    if output.starts_with('[') {
        return serde_json::from_str(output).map_err(|e| format!("docker compose ps: {e}"));
    }
    output
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).map_err(|e| format!("docker compose ps: {e}")))
        .collect()
}

/// How long `timeout` waits after its signal before it kills the check.
const KILL_AFTER: &str = "--kill-after=5";

impl DockerCompose {
    /// What is wrong with `module`: empty when it is healthy.
    pub(super) fn sick(&self, module: &str) -> Result<Vec<String>, String> {
        let on_master = match self.on_master(module) {
            Ok(on_master) => on_master,
            Err(e) => return Ok(vec![e]),
        };
        if on_master == super::OnMaster::Only(Vec::new()) {
            return Ok(Vec::new());
        }
        let listed = match self.run(module, &["ps", "--all", "--format", "json"]) {
            Ok(listed) => listed,
            // Its `.env` lacks what its provision writes: never provisioned.
            Err(e) if e.contains("required variable") => {
                return Ok(vec![format!(
                    "{module} is not provisioned yet (the install did not finish): run it again"
                )])
            }
            Err(e) => return Err(e),
        };
        let all: Vec<Container> = containers(&listed)?
            .into_iter()
            .filter(|c| on_master.runs(&c.service))
            .collect();
        let mut sick = Vec::new();
        let manifest = crate::manifests::read(&self.install, module);
        let oneshot = match &manifest {
            Ok(Some(m)) => m.health.oneshot.clone(),
            _ => Vec::new(),
        };
        if all.is_empty() {
            sick.push(format!("{module} has no container"));
        }
        for c in all.iter().filter(|c| !c.done(&oneshot)) {
            if c.state != "running" || !(c.health.is_empty() || c.health == "healthy") {
                let health = if c.health.is_empty() {
                    String::new()
                } else {
                    format!(", {}", c.health)
                };
                sick.push(format!("{module}/{} is {}{health}", c.service, c.state));
            }
        }
        match manifest {
            Ok(Some(m)) => sick.extend(self.manifest_sick(module, &m.health, &all, &on_master)),
            Ok(None) => {}
            Err(e) => sick.push(e),
        }
        Ok(sick)
    }

    fn manifest_sick(
        &self,
        module: &str,
        health: &Health,
        all: &[Container],
        on_master: &super::OnMaster,
    ) -> Vec<String> {
        let mut sick = Vec::new();
        for s in health.services.iter().filter(|s| on_master.runs(s)) {
            if !all.iter().any(|c| &c.service == s) {
                sick.push(format!("{module}/{s} has no container"));
            }
        }
        for check in health.checks.iter().filter(|c| on_master.runs(&c.service)) {
            let mut args = vec!["exec", "-T", check.service.as_str()];
            args.extend(check.command.iter().map(String::as_str));
            let run = self.compose(module, &args).and_then(|cmd| {
                let secs = check.timeout_secs.to_string();
                let mut all = vec![KILL_AFTER.to_string(), secs, cmd.program];
                all.extend(cmd.args);
                self.runner.run(&Cmd::new("timeout", all))
            });
            if let Err(e) = run {
                sick.push(format!(
                    "{module}/{}: the check {} failed: {e}",
                    check.service, check.command[0]
                ));
            }
        }
        sick
    }
}
