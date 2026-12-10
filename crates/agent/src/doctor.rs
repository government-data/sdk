//! `qd doctor`: what an installation needs that a person can check on the
//! master, each with how to put it right (decision 0025): the names the
//! machines and the browser reach, the web's certificate, the core's answer
//! and version, the internal certificate, the modules' health, and the
//! server's own patches (decision 0031: a reboot or a security update
//! pending). Reads the installation's files, asks the core and simulates
//! apt's upgrade; changes nothing. Never prints a secret.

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

/// The core answering, with the installed version, and the modules healthy.
pub fn core_and_modules(paths: &Paths) -> Vec<Finding> {
    let host = match crate::service::assemble(paths) {
        Ok(host) => host,
        Err(e) => return vec![finding("core", Outcome::Fail, e)],
    };
    host.doctor()
}

/// The apt configuration install.sh (and the core's join.sh) writes for
/// the server's automatic security updates.
pub const SECURITY_UPDATES_CONF: &str = "etc/apt/apt.conf.d/52quality-data-security-updates";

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

/// The server's own patches under `root` (decision 0031): a reboot an
/// update asked for (`/var/run/reboot-required`, with the packages that
/// asked), security upgrades waiting (`pending`, `None` when not known),
/// and whether install.sh set up the automatic ones.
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
                "an update needs this server restarted{by}: reboot it in a maintenance window \
                 (its modules come back by themselves)"
            ),
        ));
    } else {
        out.push(finding("reboot", Outcome::Pass, "none pending"));
    }
    let automatic = root.join(SECURITY_UPDATES_CONF).exists();
    out.push(match pending {
        None => finding(
            "security updates",
            Outcome::Pass,
            "no apt on this server: not checked (keep its security updates yourself)",
        ),
        Some(n) if n > 0 => finding(
            "security updates",
            Outcome::Warn,
            format!(
                "{n} waiting: {} or apply them now (apt-get update && apt-get upgrade)",
                if automatic {
                    "unattended-upgrades applies them within a day"
                } else {
                    "they are not automatic here (install.sh --security-updates on sets that up)"
                }
            ),
        ),
        Some(_) if !automatic => finding(
            "security updates",
            Outcome::Warn,
            "none waiting, but they are not automatic here: run install.sh again \
             (--security-updates on), or keep them with your own tools",
        ),
        Some(_) => finding(
            "security updates",
            Outcome::Pass,
            "none waiting; automatic (security origin only, no automatic reboot)",
        ),
    });
    out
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
    out.extend(core_and_modules(paths));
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
