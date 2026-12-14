//! `qd status`: what is installed and what the update engine is doing, read
//! from the installation's own files, without calling anyone (decision
//! 0012, step 12's check): the platform version and its modules from
//! `installed.json`, the phase and the last outcome from the state file,
//! and an install in progress from `install.json`.

use updater::state::State;

use crate::compose::Record;
use crate::install::Progress;
use crate::paths::Paths;

/// The report, a line per fact; `Err` when nothing is installed yet (and no
/// install is in progress) or a file does not read.
pub fn report(paths: &Paths) -> Result<String, String> {
    let record = read_record(paths)?;
    let installing = Progress::load(&paths.install_progress())?;
    let state = State::load(&paths.state_file())?;
    if record.is_none() && installing.is_none() {
        return Err(format!(
            "nothing is installed: {} does not exist",
            paths.installed_record().display()
        ));
    }
    let mut out = String::new();
    if let Some(r) = &record {
        out.push_str(&format!("version:  {}\n", r.now.version));
    }
    out.push_str(&agent_lines(paths));
    out.push_str(&crate::origin::status_lines(paths));
    if let Some(p) = &installing {
        out.push_str(&format!(
            "install:  {} in progress, next step {}\n",
            p.version,
            serde_json::to_value(p.step)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default()
        ));
    }
    match &state {
        Some(s) => {
            out.push_str(&format!("phase:    {}", s.phase.name()));
            if let Some(t) = s.phase.target() {
                out.push_str(&format!(" (to {})", t.version));
            }
            out.push('\n');
            // What the index says of the installed version (decision 0029).
            if let Some(support) = &s.support {
                let mark = if support.warns() { "WARN " } else { "" };
                out.push_str(&format!(
                    "support:  {mark}{}\n",
                    support.describe(&s.installed_version)
                ));
            }
            if let Some(a) = s.available.as_ref().filter(|a| a.urgent) {
                out.push_str(&format!(
                    "urgent:   {} does not wait for the window (automatic mode)\n",
                    a.version
                ));
            }
            // The DRBD lake during the update under way.
            if let Some(lake) = &s.lake {
                out.push_str(&match (&lake.machine, &lake.why) {
                    (Some(m), _) if lake.reverted => {
                        format!("lake:     taken back from the copy on {m}\n")
                    }
                    (Some(m), _) => {
                        format!("lake:     the copy on {m} is kept apart ({})\n", lake.id)
                    }
                    (None, why) => format!("lake:     dumped ({})\n", why.as_deref().unwrap_or("")),
                });
            }
            if let Some(last) = &s.last {
                out.push_str(&format!(
                    "last:     {:?} {} (from {}) at {}\n",
                    last.kind,
                    last.version,
                    last.from,
                    last.at.to_rfc3339()
                ));
                // Why it did not update: the cause and the failing
                // containers' last lines, indented under it.
                let failed = !matches!(last.kind, updater::state::OutcomeKind::Updated);
                if !failed {
                    if let Some(lake) = last.detail.lines().find_map(|l| l.strip_prefix("Lake: ")) {
                        out.push_str(&format!("lake:     {lake}\n"));
                    }
                }
                if failed || matches!(s.phase, updater::state::Phase::Critical { .. }) {
                    let mut lines = last.detail.lines();
                    out.push_str(&format!("why:      {}\n", lines.next().unwrap_or_default()));
                    for line in lines {
                        if line.is_empty() {
                            out.push('\n');
                        } else {
                            out.push_str(&format!("          {line}\n"));
                        }
                    }
                }
            }
            out.push_str(&crate::restore::status_lines(s));
        }
        None => out.push_str("phase:    no state file yet (the service has not run)\n"),
    }
    if let Some(r) = &record {
        out.push_str("modules:\n");
        for module in &r.now.order {
            let version = r
                .now
                .modules
                .get(module)
                .map_or("?", |m| m.version.as_str());
            out.push_str(&format!("  {module} {version}\n"));
        }
    }
    Ok(out)
}

fn read_record(paths: &Paths) -> Result<Option<Record>, String> {
    let path = paths.installed_record();
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;

/// The agent's own line (gap 6): its version, its last replacement, and a
/// release's agent that did not take over.
fn agent_lines(paths: &Paths) -> String {
    use crate::self_update::{reason, version, Record};
    let home = paths.agent_home();
    let mut out = format!("agent:    {}", version());
    if let Some(r) = Record::read(&home.join("replaced")) {
        out.push_str(&format!(
            " (replaced itself at {}, from {})",
            r.get("at").unwrap_or("?"),
            r.get("from_version").unwrap_or("?")
        ));
    }
    out.push('\n');
    if home.join("pending").exists() {
        out.push_str("          a release's agent is on trial (pending)\n");
    }
    for name in ["rolled-back.new", "rolled-back"] {
        if let Some(r) = Record::read(&home.join(name)) {
            out.push_str(&format!(
                "          the release's agent {} did not take over: {}\n",
                r.get("to_version").unwrap_or("?"),
                reason(&r)
            ));
            break;
        }
    }
    out
}
