//! The agent replacing itself (gap 6 of the update tests): a platform
//! version ships the agent that applies it, per architecture, its SHA-256
//! in the signed index. The engine downloads it with the version's
//! packages ([`crate::aws::packages::download_agent`]) and, when the moment
//! of the update comes and before anything is touched, asks [`SelfUpdate::
//! step`]:
//!
//! 1. the same bytes as the running agent: nothing to do;
//! 2. a binary that already failed to take over here (`rolled-back`):
//!    refused, the update fails untouched;
//! 3. an older version than the running one: kept (never downgraded);
//! 4. an agent not run from [`Paths::agent_home`] (installed before this,
//!    from a read-only `/usr/local/bin`): kept, and it says install.sh
//!    `--agent` once lets it replace itself;
//! 5. else the new binary must answer `version` (30 s); the running one is
//!    kept as `government-data-agent.prev`, the record `pending` written and
//!    the new binary renamed over `government-data-agent`; the agent ends
//!    with [`EXIT_RESTART`] and systemd starts the new one, which goes on
//!    from the state file (the update is still `prepared`, its request not
//!    handled).
//!
//! The new binary is on trial while `pending` exists: it says it is ready
//! to systemd (`READY=1`, the unit is `Type=notify`) once its start went
//! well, and only then removes `pending` and writes `replaced`. The unit's
//! guard (`packaging/systemd/government-data-agent-guard`, run by systemd
//! before each start and after each stop, independent of either binary)
//! counts the trial's starts and records how each ended; at the third
//! start of a binary that never said it was ready (it exited, crashed, or
//! hung past `TimeoutStartSec`) it puts `government-data-agent.prev` back and
//! writes `rolled-back.new` with why. The previous agent, started again,
//! logs it, keeps it as `rolled-back` and fails the update with that
//! reason. The master is never left without the agent that ran before.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use updater::engine::AgentStep;
use updater::state::TargetAgent;

use crate::paths::Paths;

/// The agent's exit status when it stops for its service to start the
/// binary it just put (the unit restarts it, and takes it as no failure).
pub const EXIT_RESTART: u8 = 75;
/// The binary's name in [`Paths::agent_home`].
pub const BINARY: &str = "government-data-agent";
/// How long the new binary has to answer `version`.
const PREFLIGHT: Duration = Duration::from_secs(30);

/// The build's tag (`QD_BUILD` when it was compiled: a commit, a
/// pipeline), beside its version, so two builds of one version are told
/// apart.
pub const BUILD: Option<&str> = option_env!("QD_BUILD");

/// The agent's version as it says it: `0.25.2`, or `0.25.2+<build>`.
pub fn version() -> String {
    match BUILD.filter(|b| !b.trim().is_empty()) {
        Some(b) => format!("{}+{}", env!("CARGO_PKG_VERSION"), b.trim()),
        None => env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// What `government-data-agent version` prints.
pub fn version_line() -> String {
    format!("{BINARY} {}", version())
}

/// The running agent: where its binary is and what it is.
#[derive(Debug, Clone)]
pub struct SelfUpdate {
    home: PathBuf,
    exe: PathBuf,
    sha256: String,
    version: semver::Version,
}

/// A record in [`Paths::agent_home`]: `key=value` lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record(Vec<(String, String)>);

impl Record {
    pub fn read(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        Some(Self(
            text.lines()
                .filter_map(|l| l.split_once('='))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect(),
        ))
    }

    /// The last value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn text(&self) -> String {
        self.0.iter().map(|(k, v)| format!("{k}={v}\n")).collect()
    }

    fn with(mut self, key: &str, value: &str) -> Self {
        // One line per value: a reason never carries a newline.
        let value = value.replace(['\n', '\r'], " ");
        self.0.push((key.to_string(), value));
        self
    }
}

/// Why a trial ended: the guard's reason, with how the last start ended.
pub fn reason(r: &Record) -> String {
    let mut why = r
        .get("reason")
        .unwrap_or("it did not say it was ready")
        .to_string();
    if let Some(exit) = r.get("last_exit").filter(|e| !e.is_empty()) {
        why.push_str(&format!(" (last start: {exit})"));
    }
    why
}

impl SelfUpdate {
    /// The agent running now, from `/proc/self/exe`.
    pub fn current(paths: &Paths) -> Result<Self, String> {
        let exe = own_exe()?;
        let sha256 = sha256_of(Path::new("/proc/self/exe"))?;
        Ok(Self::new(&paths.agent_home(), exe, sha256))
    }

    /// An agent at `exe` with those bytes, its records under `home`.
    pub fn new(home: &Path, exe: PathBuf, sha256: String) -> Self {
        Self {
            home: home.to_path_buf(),
            exe,
            sha256,
            version: semver::Version::parse(env!("CARGO_PKG_VERSION"))
                .unwrap_or_else(|_| semver::Version::new(0, 0, 0)),
        }
    }

    /// With another version (tests).
    pub fn at_version(mut self, version: semver::Version) -> Self {
        self.version = version;
        self
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    fn file(&self, name: &str) -> PathBuf {
        self.home.join(name)
    }

    /// Take the release's agent `a` (the module's documentation).
    pub fn step(&self, a: &TargetAgent) -> AgentStep {
        if a.sha256 == self.sha256 {
            return AgentStep::Current;
        }
        if let Some(r) = Record::read(&self.file("rolled-back")) {
            if r.get("to_sha256") == Some(a.sha256.as_str()) {
                return AgentStep::Refused(reason(&r));
            }
        }
        // The downgrade guard's own comparison (precedence); a version
        // that does not parse is never put, rather than skip the check.
        match updater::engine::compare_versions(&a.version, &self.version.to_string()) {
            None => {
                return AgentStep::Refused(format!(
                    "the release's agent version {:?} is not a version: not put in place",
                    a.version
                ));
            }
            Some(std::cmp::Ordering::Less) => {
                tracing::info!(
                    offered = %a.version,
                    running = %self.version,
                    "the release's agent is older than this one: kept"
                );
                return AgentStep::Current;
            }
            Some(_) => {}
        }
        if self.exe != self.file(BINARY) {
            tracing::warn!(
                exe = %self.exe.display(),
                "this agent does not run from {}: it cannot replace itself; run install.sh \
                 with --agent once (it keeps applying the update itself)",
                self.file(BINARY).display()
            );
            return AgentStep::Current;
        }
        match self.put(a) {
            Ok(()) => AgentStep::Restart,
            Err(why) => {
                tracing::warn!(agent = %a.version, "the release's agent was not put: {why}");
                let record = Record::default()
                    .with("to_sha256", &a.sha256)
                    .with("to_version", &a.version)
                    .with("reason", &why);
                let _ = write_atomic(&self.file("rolled-back"), record.text().as_bytes(), 0o600);
                AgentStep::Refused(why)
            }
        }
    }

    /// Check the new binary and put it in place of the running one.
    fn put(&self, a: &TargetAgent) -> Result<(), String> {
        let got = sha256_of(&a.path)?;
        if got != a.sha256 {
            return Err(format!(
                "{}: the SHA-256 is {got}, the index says {}",
                a.path.display(),
                a.sha256
            ));
        }
        let new = self.file(&format!("{BINARY}.new"));
        copy_atomic(&a.path, &new, 0o755)?;
        let said = preflight(&new).inspect_err(|_| {
            let _ = std::fs::remove_file(&new);
        })?;
        tracing::info!(agent = %a.version, said = %said, "the release's agent answers");
        copy_atomic(&self.exe, &self.file(&format!("{BINARY}.prev")), 0o755)?;
        let pending = Record::default()
            .with("from_sha256", &self.sha256)
            .with("from_version", &version())
            .with("to_sha256", &a.sha256)
            .with("to_version", &a.version)
            .with("at", &chrono::Utc::now().to_rfc3339())
            .with("starts", "0");
        write_atomic(&self.file("pending"), pending.text().as_bytes(), 0o600)?;
        std::fs::rename(&new, self.file(BINARY))
            .map_err(|e| format!("could not put {}: {e}", self.file(BINARY).display()))?;
        sync_dir(&self.home);
        // A refusal of this same binary before is forgotten: it is put again.
        let _ = std::fs::remove_file(self.file("rolled-back"));
        tracing::info!(
            from = %version(),
            from_sha256 = %short(&self.sha256),
            to = %a.version,
            to_sha256 = %short(&a.sha256),
            "the agent put the release's agent in its place: it restarts into it"
        );
        Ok(())
    }

    /// At start: log what runs, and a fall back the guard made. Returns
    /// whether this start is a new binary's trial.
    pub fn starting(&self) -> bool {
        tracing::info!(
            version = %version(),
            sha256 = %short(&self.sha256),
            exe = %self.exe.display(),
            "the agent starts"
        );
        let back = self.file("rolled-back.new");
        if let Some(r) = Record::read(&back) {
            tracing::warn!(
                agent = r.get("to_version").unwrap_or("?"),
                to_sha256 = %short(r.get("to_sha256").unwrap_or("")),
                "the release's agent did not take over, the previous agent runs again: {}",
                reason(&r)
            );
            let _ = std::fs::rename(&back, self.file("rolled-back"));
        }
        let trial = self.file("pending").exists();
        if trial {
            tracing::info!("this binary is on trial: it is kept once its start went well");
        }
        trial
    }

    /// The start went well: a trial is over (`pending` removed, `replaced`
    /// written); systemd is told the service is ready.
    pub fn ready(&self, trial: bool) {
        if trial {
            if let Some(p) = Record::read(&self.file("pending")) {
                if p.get("to_sha256") == Some(self.sha256.as_str()) {
                    let replaced = Record::default()
                        .with("from_version", p.get("from_version").unwrap_or("?"))
                        .with("from_sha256", p.get("from_sha256").unwrap_or(""))
                        .with("to_version", &version())
                        .with("to_sha256", &self.sha256)
                        .with("at", &chrono::Utc::now().to_rfc3339());
                    let _ = write_atomic(&self.file("replaced"), replaced.text().as_bytes(), 0o600);
                    tracing::info!(
                        from = p.get("from_version").unwrap_or("?"),
                        to = %version(),
                        sha256 = %short(&self.sha256),
                        "the agent replaced itself: the new binary runs"
                    );
                }
            }
            let _ = std::fs::remove_file(self.file("pending"));
            sync_dir(&self.home);
        }
        notify_ready();
    }
}

/// The running binary's path (`/proc/self/exe`, without a "(deleted)").
fn own_exe() -> Result<PathBuf, String> {
    let p = std::fs::read_link("/proc/self/exe").map_err(|e| format!("/proc/self/exe: {e}"))?;
    let s = p.to_string_lossy();
    Ok(PathBuf::from(
        s.strip_suffix(" (deleted)").unwrap_or(&s).to_string(),
    ))
}

/// The first 12 characters of a SHA-256, for a log line.
pub fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

pub fn sha256_of(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hex::encode(hash.finalize()))
}

/// `binary version` answers `government-data-agent …` within [`PREFLIGHT`].
fn preflight(binary: &Path) -> Result<String, String> {
    let mut tries = 0;
    let mut child = loop {
        let spawned = std::process::Command::new(binary)
            .arg("version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn();
        match spawned {
            // Just written: a child another thread forked meanwhile may
            // still hold it open for writing until it execs (ETXTBSY).
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("it does not run here: {e}")),
            Ok(child) => break child,
        }
    };
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < PREFLIGHT => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "it did not answer `version` in {} s",
                    PREFLIGHT.as_secs()
                ));
            }
            Err(e) => return Err(format!("it does not run here: {e}")),
        }
    };
    let mut out = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut out);
    }
    let line = out.lines().next().unwrap_or_default().trim().to_string();
    if !status.success() || !line.starts_with(&format!("{BINARY} ")) {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        let said = if line.is_empty() {
            err.lines().last().unwrap_or_default().trim().to_string()
        } else {
            line
        };
        return Err(format!(
            "it does not run here: `version` ended {status} ({said:?})"
        ));
    }
    Ok(line)
}

fn copy_atomic(from: &Path, to: &Path, mode: u32) -> Result<(), String> {
    let bytes = std::fs::read(from).map_err(|e| format!("{}: {e}", from.display()))?;
    write_atomic(to, &bytes, mode)
}

/// Written beside, flushed and renamed: never half a file.
fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let what = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(what)?;
    }
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp).map_err(what)?;
    f.write_all(bytes).map_err(what)?;
    f.set_permissions(std::fs::Permissions::from_mode(mode))
        .map_err(what)?;
    f.sync_all().map_err(what)?;
    std::fs::rename(&tmp, path).map_err(what)
}

fn sync_dir(dir: &Path) {
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

/// `READY=1` to systemd's `NOTIFY_SOCKET` (`Type=notify`); nothing without
/// one (run by hand, or an older unit).
pub fn notify_ready() {
    let Some(socket) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let sent = (|| -> std::io::Result<()> {
        let s = std::os::unix::net::UnixDatagram::unbound()?;
        let name = socket.to_string_lossy();
        if let Some(abstract_name) = name.strip_prefix('@') {
            use std::os::linux::net::SocketAddrExt;
            let addr = std::os::unix::net::SocketAddr::from_abstract_name(abstract_name)?;
            s.send_to_addr(b"READY=1", &addr)?;
        } else {
            s.send_to(b"READY=1", name.as_ref())?;
        }
        Ok(())
    })();
    if let Err(e) = sent {
        tracing::warn!("could not tell systemd the agent is ready: {e}");
    }
}

#[cfg(test)]
#[path = "self_update_tests.rs"]
mod tests;
