//! A failed start's or health check's cause (gap 8 of the update tests,
//! 2026-12-09): the last lines of each of the module's containers that is
//! not running well (exited, restarting, dead, unhealthy), bounded and
//! masked ([`crate::log_tail`]), logged at WARN in the agent's journal
//! (which the collector ships) and kept for the update's outcome.

use super::health::containers;
use super::DockerCompose;
use crate::command::Cmd;
use crate::log_tail::{last_lines, redact, TAIL_BYTES, TAIL_LINES};

/// The most containers of a module whose lines are read.
const MOST: usize = 2;

impl DockerCompose {
    /// `module`'s failing containers' last lines kept (and logged); what
    /// is wrong with it is returned, to name it in the error. Nothing is
    /// kept when it cannot be listed.
    pub(super) fn keep_failure_logs(&self, module: &str) -> Vec<String> {
        let listed = match self.run(module, &["ps", "--all", "--format", "json"]) {
            Ok(listed) => listed,
            Err(e) => {
                tracing::debug!(%module, "its containers could not be listed: {e}");
                return Vec::new();
            }
        };
        let Ok(all) = containers(&listed) else {
            return Vec::new();
        };
        let oneshot = match crate::manifests::read(&self.install, module) {
            Ok(Some(m)) => m.health.oneshot.clone(),
            _ => Vec::new(),
        };
        let failing: Vec<_> = all
            .iter()
            .filter(|c| !c.done(&oneshot))
            .filter(|c| c.state != "running" || !(c.health.is_empty() || c.health == "healthy"))
            .filter(|c| !c.name.is_empty())
            .collect();
        let mut sick = Vec::new();
        for c in failing.iter().take(MOST) {
            let state = if c.health.is_empty() {
                c.state.clone()
            } else {
                format!("{}, {}", c.state, c.health)
            };
            sick.push(format!("{} is {state}", c.name));
            let lines = match self.runner.run(&tail(&c.name)) {
                Ok(out) => last_lines(&redact(&out), TAIL_BYTES),
                Err(e) => {
                    tracing::debug!(%module, container = %c.name, "its logs: {e}");
                    continue;
                }
            };
            if lines.is_empty() {
                continue;
            }
            tracing::warn!(
                %module,
                container = %c.name,
                state = %state,
                lines = %lines,
                "a failing container's last lines"
            );
            self.failure_logs
                .borrow_mut()
                .push(format!("Last lines of {} ({state}):\n{lines}", c.name));
        }
        sick
    }

    /// The lines kept since last taken.
    pub fn take_failure_logs(&self) -> Vec<String> {
        std::mem::take(&mut *self.failure_logs.borrow_mut())
    }
}

/// `docker logs --tail 50 NAME`, its output and errors as one (a
/// container's own errors go to Docker's standard error).
fn tail(name: &str) -> Cmd {
    let script = r#"exec docker logs --tail "$1" "$2" 2>&1"#;
    Cmd::new(
        "sh",
        [
            "-c".to_string(),
            script.to_string(),
            "sh".to_string(),
            TAIL_LINES.to_string(),
            name.to_string(),
        ],
    )
}

#[cfg(test)]
mod tests {
    use crate::command::fake::Fake;
    use crate::paths::Paths;

    use super::*;

    #[test]
    fn a_failing_container_s_last_lines_are_kept_masked() {
        let root = std::env::temp_dir().join(format!("agent-logs-{}", std::process::id()));
        let mut c = DockerCompose::new(&Paths::under(&root));
        let ps = "{\"Name\":\"core-postgres-1\",\"Service\":\"postgres\",\"State\":\"restarting\",\"ExitCode\":1}\n\
                  {\"Name\":\"core-api-1\",\"Service\":\"api\",\"State\":\"running\",\"Health\":\"healthy\"}";
        let said = "LOG: starting\nFATAL:  database files are incompatible with server\n\
                    DETAIL:  The data directory was initialized by PostgreSQL version 16\n\
                    password=hunter2";
        c.runner = Box::new(
            Fake::default()
                .answer(" ps --all", Ok(ps))
                .answer("docker logs", Ok(said)),
        );
        let sick = c.keep_failure_logs("core");
        assert_eq!(sick, ["core-postgres-1 is restarting"]);
        let logs = c.take_failure_logs();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].starts_with("Last lines of core-postgres-1 (restarting):\nLOG: starting"));
        assert!(logs[0].contains("initialized by PostgreSQL version 16"));
        assert!(logs[0].contains("password=[redacted]") && !logs[0].contains("hunter2"));
        assert!(c.take_failure_logs().is_empty(), "taken once");
    }
}
