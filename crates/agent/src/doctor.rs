//! `qd doctor`: what an installation needs that a person can check on the
//! master, each with how to put it right (decision 0025): the names the
//! machines and the browser reach, the web's certificate, the core's answer
//! and version, the internal certificate, the modules' health, and, for
//! the server's IT (decision 0031 as amended: the OS's updates are IT's),
//! Docker's version against the supported one, a reboot or security
//! updates pending. Reads the installation's files, asks the core and
//! Docker and simulates apt's upgrade; changes nothing. Never prints a
//! secret.

use std::net::ToSocketAddrs;
use std::path::Path;

use crate::paths::Paths;

/// How a check came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Warn,
    Fail,
}

impl Outcome {
    fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

/// One check: what, how it came out, and what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub check: &'static str,
    pub outcome: Outcome,
    pub detail: String,
}

fn finding(check: &'static str, outcome: Outcome, detail: impl Into<String>) -> Finding {
    Finding {
        check,
        outcome,
        detail: detail.into(),
    }
}

/// `key` of the core's `.env`, if set.
fn core_env(install: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(install.join("core/.env")).ok()?;
    let prefix = format!("{key}=");
    text.lines()
        .filter_map(|l| l.trim().strip_prefix(prefix.as_str()))
        .map(|v| v.trim().trim_matches('"').to_string())
        .rfind(|v| !v.is_empty())
}

/// Whether `name` resolves on this server.
fn resolves(name: &str) -> bool {
    (name, 443)
        .to_socket_addrs()
        .is_ok_and(|mut a| a.next().is_some())
}

/// The names: the web's domain and the master's machine name must resolve
/// here (the modules and the joining machines reach them by name).
pub fn names(install: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    for (check, key, why) in [
        (
            "domain",
            "APP_DOMAIN",
            "the browser, the modules' sign-in and joining machines reach it",
        ),
        (
            "machine name",
            "INTERNAL_DOMAIN",
            "the internal entry point and the joined machines reach it",
        ),
    ] {
        match core_env(install, key) {
            None => out.push(finding(check, Outcome::Fail, format!("no {key} in the core's .env: run install.sh again"))),
            Some(name) if resolves(&name) => out.push(finding(check, Outcome::Pass, format!("{name} resolves"))),
            Some(name) => out.push(finding(
                check,
                Outcome::Fail,
                format!("{name} does not resolve here ({why}): give it this server's address in the DNS (or /etc/hosts)"),
            )),
        }
    }
    out
}

/// The web's certificate: a public one (ACME, or the customer's), one the
/// installation's CA signs (joins and the modules' sign-in trust it), or a
/// self-signed one, which nothing can trust.
pub fn web_certificate(install: &Path) -> Finding {
    use x509_cert::der::DecodePem;
    let check = "web certificate";
    if core_env(install, "QD_TLS_MODE").as_deref() == Some("acme") {
        return finding(check, Outcome::Pass, "Let's Encrypt (acme)");
    }
    let core = install.join("core");
    let read = |f: &str| {
        std::fs::read_to_string(core.join(f))
            .ok()
            .and_then(|pem| x509_cert::Certificate::from_pem(pem.as_bytes()).ok())
    };
    let Some(web) = read("certs/local.crt") else {
        return finding(
            check,
            Outcome::Fail,
            "no certs/local.crt: run install.sh again",
        );
    };
    let (issuer, subject) = (&web.tbs_certificate.issuer, &web.tbs_certificate.subject);
    if issuer == subject {
        return finding(
            check,
            Outcome::Fail,
            "self-signed: joining machines and the modules' sign-in refuse it; run install.sh again \
             (it issues one from the installation's CA) or give --tls-cert/--tls-key or --tls-mode acme",
        );
    }
    match read("ca/ca.crt") {
        Some(ca) if *issuer == ca.tbs_certificate.subject => finding(
            check,
            Outcome::Pass,
            "the installation's CA: browsers need that CA trusted (ca.crt), the machines and modules trust it already",
        ),
        _ => finding(check, Outcome::Pass, format!("issued by {issuer}")),
    }
}

/// The internal certificate (the updater's, for the internal entry point).
pub fn internal_certificate(paths: &Paths) -> Finding {
    let check = "internal certificate";
    if paths.internal_certificate().exists() {
        finding(
            check,
            Outcome::Pass,
            "in place (qd renew renews it when due)",
        )
    } else {
        finding(
            check,
            Outcome::Fail,
            "missing: run install.sh again (updater-certificate)",
        )
    }
}

/// The enrolment certificate (Roles Anywhere's, decision 0035): how long it
/// has left and whether this server renews it itself. None on an origin
/// read without one.
pub fn enrolment_certificate(paths: &Paths, now: i64) -> Option<Finding> {
    let check = "enrolment certificate";
    let pem = std::fs::read_to_string(paths.certificate()).ok()?;
    let held = match crate::enrol_renew::held(&pem) {
        Ok(h) => h,
        Err(e) => return Some(finding(check, Outcome::Fail, e)),
    };
    let days = (held.not_after - now).div_euclid(86_400);
    let renews = crate::enrol_renew::service_url_file(paths).exists();
    Some(if now >= held.not_after {
        finding(
            check,
            Outcome::Fail,
            "expired: no update can be downloaded; ask the publisher for a token (qsdk token renew) and run the installer again",
        )
    } else if !renews {
        finding(
            check,
            if days < 30 { Outcome::Warn } else { Outcome::Pass },
            format!("{days} days left; enrolled offline, so the publisher signs the next one (qsdk sign-enrolment)"),
        )
    } else if now >= held.due_at() + 7 * 86_400 {
        finding(
            check,
            Outcome::Warn,
            format!("{days} days left and not renewed yet: see the agent's log (\"enrolment certificate\"), or run qd renew --enrolment"),
        )
    } else {
        finding(
            check,
            Outcome::Pass,
            format!("{days} days left; renewed by the agent at two thirds of its life"),
        )
    })
}

/// The core answering, with the installed version, and the modules healthy.
pub fn core_and_modules(paths: &Paths) -> Vec<Finding> {
    let host = match crate::service::assemble(paths) {
        Ok(host) => host,
        Err(e) => return vec![finding("core", Outcome::Fail, e)],
    };
    host.doctor()
}

/// How many of the upgrades in `apt-get -s upgrade`'s output come from a
/// security origin (`Inst libc6 [2.36-9] (2.36-9+deb12u4
/// Debian-Security:12/stable-security [amd64])`, Ubuntu's
/// `…/noble-security`).
pub fn security_upgrades(simulation: &str) -> usize {
    simulation
        .lines()
        .filter(|l| l.starts_with("Inst "))
        .filter(|l| l.contains("-security") || l.contains("Debian-Security"))
        .count()
}

/// The security upgrades waiting on this server, from apt's simulation of
/// an upgrade with the package lists it has; `None` when the server has no
/// apt or apt could not tell.
fn pending_security_upgrades() -> Option<usize> {
    let out = std::process::Command::new("apt-get")
        .args(["-s", "-o", "Debug::NoLocking=1", "upgrade"])
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| security_upgrades(&String::from_utf8_lossy(&out.stdout)))
}

/// Who keeps the server's operating system patched: never the platform
/// (decision 0031 as amended on 2026-12-10, the user's ruling: "las
/// actualizaciones de seguridad las administra TI").
const IT_OWNS_IT: &str = "managed by your IT's process, not by Government Data";

/// The server's own patches under `root`, reported for its IT (decision
/// 0031 as amended): a reboot an update asked for
/// (`/var/run/reboot-required`, with the packages that asked) and security
/// upgrades waiting (`pending`, `None` when not known). Information only:
/// WARN at most, never FAIL; the platform applies nothing.
pub fn host_updates(root: &Path, pending: Option<usize>) -> Vec<Finding> {
    let mut out = Vec::new();
    let flag = root.join("var/run/reboot-required");
    if flag.exists() {
        let pkgs =
            std::fs::read_to_string(root.join("var/run/reboot-required.pkgs")).unwrap_or_default();
        let mut pkgs: Vec<&str> = pkgs.split_whitespace().collect();
        pkgs.sort_unstable();
        pkgs.dedup();
        let by = if pkgs.is_empty() {
            String::new()
        } else {
            format!(" (asked by {})", pkgs.join(", "))
        };
        out.push(finding(
            "reboot",
            Outcome::Warn,
            format!(
                "an OS update needs this server restarted{by}; for IT to schedule ({IT_OWNS_IT}): \
                 the agent and Docker start with the server and the modules come back by themselves"
            ),
        ));
    } else {
        out.push(finding("reboot", Outcome::Pass, "none pending"));
    }
    out.push(match pending {
        None => finding(
            "security updates",
            Outcome::Pass,
            format!("no apt on this server: not checked ({IT_OWNS_IT})"),
        ),
        Some(n) if n > 0 => finding(
            "security updates",
            Outcome::Warn,
            format!("{n} OS security update(s) waiting, for IT to apply ({IT_OWNS_IT})"),
        ),
        Some(_) => finding(
            "security updates",
            Outcome::Pass,
            format!("none waiting ({IT_OWNS_IT})"),
        ),
    });
    out
}

/// The oldest Docker Engine and Compose plugin the installation is
/// verified with, and the majors it is verified on: the same values
/// packaging/docker-apt.sh holds (`DOCKER_FLOOR_*`, the majors of
/// `DOCKER_ENGINE_VERSION` / `DOCKER_COMPOSE_VERSION`; a test keeps them
/// equal).
pub const DOCKER_FLOOR_ENGINE: &str = "29.4.1";
pub const DOCKER_FLOOR_COMPOSE: &str = "5.1.3";
pub const DOCKER_ENGINE_MAJOR: u64 = 29;
pub const DOCKER_COMPOSE_MAJOR: u64 = 5;

/// A version's numbers (`v5.1.3`, `29.10.0`, `5.8.0-desktop.1` →
/// `[5, 8, 0]`): a leading `v` and anything after the dotted numbers
/// ignored; `None` when it starts with no number.
fn version_numbers(v: &str) -> Option<Vec<u64>> {
    let v = v.trim().trim_start_matches('v');
    let end = v
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(v.len());
    let nums: Vec<u64> = v[..end]
        .split('.')
        .filter(|p| !p.is_empty())
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    (!nums.is_empty()).then_some(nums)
}

/// What is wrong with `have` against `floor` and `major`, if anything.
fn version_gap(what: &str, have: &str, floor: &str, major: u64) -> Option<String> {
    let Some(h) = version_numbers(have) else {
        return Some(format!("{what} says version {have:?}, which is not read"));
    };
    let f = version_numbers(floor).unwrap_or_default();
    if h < f {
        return Some(format!("{what} {have} is older than the supported {floor}"));
    }
    (h[0] != major).then(|| {
        format!("{what} {have} is not of the supported major {major} (not verified with it)")
    })
}

/// The host's Docker against what the installation is verified with
/// (decision 0031 as amended: IT updates the OS, Docker included; an
/// upgrade that moves Docker out of the range shows here). `engine` and
/// `compose` are what `docker version` and `docker compose version` said,
/// `None` when they did not answer. WARN at most.
pub fn docker_versions(engine: Option<&str>, compose: Option<&str>) -> Finding {
    let check = "docker";
    let (Some(engine), Some(compose)) = (engine, compose) else {
        return finding(
            check,
            Outcome::Warn,
            "Docker or its Compose plugin did not say its version: is the docker service running?",
        );
    };
    let gaps: Vec<String> = [
        version_gap(
            "Docker Engine",
            engine,
            DOCKER_FLOOR_ENGINE,
            DOCKER_ENGINE_MAJOR,
        ),
        version_gap(
            "the Compose plugin",
            compose,
            DOCKER_FLOOR_COMPOSE,
            DOCKER_COMPOSE_MAJOR,
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    if gaps.is_empty() {
        finding(
            check,
            Outcome::Pass,
            format!("Docker Engine {engine}, Compose {compose}"),
        )
    } else {
        finding(
            check,
            Outcome::Warn,
            format!(
                "{}: supported are Docker Engine {DOCKER_FLOOR_ENGINE} or newer of {DOCKER_ENGINE_MAJOR}.x \
                 and Compose {DOCKER_FLOOR_COMPOSE} or newer of {DOCKER_COMPOSE_MAJOR}.x; \
                 tell IT before its next OS update",
                gaps.join("; ")
            ),
        )
    }
}

/// `docker version` / `docker compose version`'s answers on this server.
fn host_docker_versions() -> (Option<String>, Option<String>) {
    let ask = |args: &[&str]| {
        let out = std::process::Command::new("docker")
            .args(args)
            .env("LC_ALL", "C")
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !text.is_empty()).then_some(text)
    };
    (
        ask(&["version", "--format", "{{.Server.Version}}"]),
        ask(&["compose", "version", "--short"]),
    )
}

/// Whether the installed version is still supported, as the index said at
/// the service's last check (decision 0029; the state file, no call):
/// withdrawn or past its support → WARN, with the version to update to.
pub fn support(paths: &Paths) -> Finding {
    let check = "support";
    let state = match updater::state::State::load(&paths.state_file()) {
        Ok(Some(state)) => state,
        Ok(None) => {
            return finding(
                check,
                Outcome::Pass,
                "not known yet: the service has not checked the index",
            )
        }
        Err(e) => return finding(check, Outcome::Warn, e),
    };
    match &state.support {
        None => finding(
            check,
            Outcome::Pass,
            format!(
                "{} is not in the channel's index, or the index was not read yet",
                state.installed_version
            ),
        ),
        Some(s) if s.warns() => finding(check, Outcome::Warn, s.describe(&state.installed_version)),
        Some(s) => finding(check, Outcome::Pass, s.describe(&state.installed_version)),
    }
}

/// Every check, in the order a person would put them right.
pub fn run(paths: &Paths) -> Vec<Finding> {
    let mut out = names(paths.install_dir());
    out.push(web_certificate(paths.install_dir()));
    out.push(internal_certificate(paths));
    out.extend(enrolment_certificate(paths, chrono::Utc::now().timestamp()));
    out.extend(core_and_modules(paths));
    let (engine, compose) = host_docker_versions();
    out.push(docker_versions(engine.as_deref(), compose.as_deref()));
    out.extend(host_updates(paths.host_root(), pending_security_upgrades()));
    out.push(support(paths));
    out.push(crate::origin::doctor(paths));
    out.extend(crate::offsite::doctor(paths));
    out
}

/// The findings as lines: `PASS check: detail`.
pub fn report(findings: &[Finding]) -> String {
    findings
        .iter()
        .map(|f| format!("{}  {}: {}\n", f.outcome.label(), f.check, f.detail))
        .collect()
}

#[cfg(test)]
#[path = "doctor_tests.rs"]
mod tests;
