//! Every image a platform version names is scanned for known
//! vulnerabilities before it is published (decision 0031): the module's own
//! images and the third-party ones mirrored into the installations'
//! registry alike. Trivy, pinned by version and digest ([`TRIVY_IMAGE`]),
//! reads each image (from the local Docker when it holds that digest, else
//! from the registry with ECR's credentials) with its vulnerability
//! database kept in a cache between runs.
//!
//! A finding at or above the threshold (`CRITICAL` by default) refuses the
//! version, unless the allowlist names it. The allowlist is Trivy's own
//! `.trivyignore.yaml` shape, so the modules' CI reads the same file:
//!
//! ```yaml
//! vulnerabilities:
//!   - id: CVE-2026-0001
//!     statement: why it does not reach us, and what will fix it
//!     expired_at: 2027-01-31
//! ```
//!
//! Every entry needs a statement and an expiry; an entry past its expiry
//! refuses the version too, whether its finding is still there or not, so
//! an exception is looked at again. The report (counts by severity per
//! image, what blocked, what the allowlist let through) is written into the
//! release beside its packages, `reports/<version>/image-scan.json`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use index_model::PlatformVersion;
use serde::{Deserialize, Serialize};

/// The scanner, pinned: Trivy's image by version and digest.
pub const TRIVY_IMAGE: &str =
    "docker.io/aquasec/trivy:0.77.0@sha256:6c905f47039ccead7e05e9c452b9a880e02d5a410d7eb6b70fa71fd9f7f54a36";

/// Where Trivy keeps its database between runs: a Docker volume.
pub const CACHE_VOLUME: &str = "qsdk-trivy-cache";

/// The report's key in the release bucket.
pub fn report_key(version: &str) -> String {
    format!("reports/{version}/image-scan.json")
}

/// A finding's severity, as Trivy names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Severity {
    Unknown,
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_uppercase().as_str() {
            "UNKNOWN" => Ok(Self::Unknown),
            "LOW" => Ok(Self::Low),
            "MEDIUM" => Ok(Self::Medium),
            "HIGH" => Ok(Self::High),
            "CRITICAL" => Ok(Self::Critical),
            other => Err(format!(
                "{other:?} is not a severity (CRITICAL, HIGH, MEDIUM, LOW, UNKNOWN)"
            )),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Unknown => "UNKNOWN",
            Self::Low => "LOW",
            Self::Medium => "MEDIUM",
            Self::High => "HIGH",
            Self::Critical => "CRITICAL",
        }
    }
}

/// One known vulnerability of one package of an image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Vulnerability {
    pub id: String,
    pub severity: Severity,
    pub package: String,
    pub installed: String,
    /// The first version that fixes it, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed: Option<String>,
}

/// What reads an image's vulnerabilities.
pub trait Scanner {
    /// The scanner and its version, for the report.
    fn describe(&self) -> String;
    /// Every vulnerability of `image` (a `REPO@sha256:…` reference).
    fn scan(&self, image: &str) -> Result<Vec<Vulnerability>, String>;
}

#[derive(Deserialize)]
struct TrivyReport {
    #[serde(rename = "Results", default)]
    results: Vec<TrivyResult>,
}

#[derive(Deserialize)]
struct TrivyResult {
    #[serde(rename = "Vulnerabilities", default)]
    vulnerabilities: Vec<TrivyVulnerability>,
}

#[derive(Deserialize)]
struct TrivyVulnerability {
    #[serde(rename = "VulnerabilityID")]
    id: String,
    #[serde(rename = "PkgName")]
    package: String,
    #[serde(rename = "InstalledVersion", default)]
    installed: String,
    #[serde(rename = "FixedVersion", default)]
    fixed: String,
    #[serde(rename = "Severity")]
    severity: String,
}

/// Trivy's JSON report as vulnerabilities, each (id, package, version)
/// once (the same package found by two targets is one finding).
pub fn parse_trivy(json: &[u8]) -> Result<Vec<Vulnerability>, String> {
    let report: TrivyReport =
        serde_json::from_slice(json).map_err(|e| format!("Trivy's report is not its JSON: {e}"))?;
    let mut seen = BTreeMap::new();
    for v in report.results.into_iter().flat_map(|r| r.vulnerabilities) {
        let severity = Severity::parse(&v.severity).unwrap_or(Severity::Unknown);
        let fixed = Some(v.fixed).filter(|f| !f.is_empty());
        seen.entry((v.id.clone(), v.package.clone(), v.installed.clone()))
            .or_insert(Vulnerability {
                id: v.id,
                severity,
                package: v.package,
                installed: v.installed,
                fixed,
            });
    }
    Ok(seen.into_values().collect())
}

/// An exception: a vulnerability let through until a day, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Allowed {
    pub id: String,
    pub statement: String,
    pub expired_at: NaiveDate,
}

/// Trivy's file may hold other sections (misconfigurations, secrets):
/// only `vulnerabilities` is read.
#[derive(Deserialize)]
struct AllowlistFile {
    #[serde(default)]
    vulnerabilities: Vec<AllowlistEntry>,
}

#[derive(Deserialize)]
struct AllowlistEntry {
    id: String,
    #[serde(default)]
    statement: String,
    #[serde(default)]
    expired_at: Option<String>,
}

/// The exceptions, and those past their expiry (which refuse a version).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowlist {
    pub entries: Vec<Allowed>,
    pub expired: Vec<Allowed>,
}

impl Allowlist {
    /// The allowlist in `text` (Trivy's `.trivyignore.yaml` shape) on
    /// `today`. Refused: an entry without a statement or an expiry, an id
    /// twice. An entry whose expiry is before `today` is kept in
    /// [`Allowlist::expired`]: it lets nothing through.
    pub fn parse(text: &str, today: NaiveDate) -> Result<Self, String> {
        let file: AllowlistFile = if text.trim().is_empty() {
            AllowlistFile {
                vulnerabilities: Vec::new(),
            }
        } else {
            serde_saphyr::from_str(text).map_err(|e| format!("the allowlist: {e}"))?
        };
        let mut out = Self::default();
        let mut ids = std::collections::BTreeSet::new();
        for e in file.vulnerabilities {
            let id = e.id.trim().to_string();
            if id.is_empty() {
                return Err("the allowlist: an entry has no id".into());
            }
            if !ids.insert(id.clone()) {
                return Err(format!("the allowlist names {id} twice"));
            }
            if e.statement.trim().is_empty() {
                return Err(format!(
                    "the allowlist: {id} has no statement (why it is let through)"
                ));
            }
            let Some(day) = e.expired_at.as_deref().map(str::trim) else {
                return Err(format!(
                    "the allowlist: {id} has no expired_at (YYYY-MM-DD)"
                ));
            };
            // Trivy writes a date or a full timestamp; the day is kept.
            let day = NaiveDate::parse_from_str(day.get(..10).unwrap_or(day), "%Y-%m-%d").map_err(
                |_| format!("the allowlist: {id}'s expired_at {day:?} is not YYYY-MM-DD"),
            )?;
            let allowed = Allowed {
                id,
                statement: e.statement.trim().to_string(),
                expired_at: day,
            };
            if day < today {
                out.expired.push(allowed);
            } else {
                out.entries.push(allowed);
            }
        }
        Ok(out)
    }

    fn get(&self, id: &str) -> Option<&Allowed> {
        self.entries.iter().find(|a| a.id == id)
    }
}

/// What a scan's outcome does to the publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// A blocking finding, an expired exception or an image that could not
    /// be scanned refuses the version.
    Enforce,
    /// The same, warned about; the version is published (development
    /// only).
    Warn,
    /// No scan (development only).
    Off,
}

impl Mode {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "enforce" => Ok(Self::Enforce),
            "warn" => Ok(Self::Warn),
            "off" => Ok(Self::Off),
            other => Err(format!("--scan {other:?}: enforce, warn or off")),
        }
    }
}

/// The threshold, the exceptions and what the outcome does.
#[derive(Debug, Clone)]
pub struct Policy {
    pub mode: Mode,
    pub threshold: Severity,
    pub allowlist: Allowlist,
}

/// How many findings of each severity.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub critical: usize,
    pub high: usize,
    pub medium: usize,
    pub low: usize,
    pub unknown: usize,
}

impl Counts {
    fn add(&mut self, s: Severity) {
        match s {
            Severity::Critical => self.critical += 1,
            Severity::High => self.high += 1,
            Severity::Medium => self.medium += 1,
            Severity::Low => self.low += 1,
            Severity::Unknown => self.unknown += 1,
        }
    }
}

/// A finding the allowlist let through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Excepted {
    #[serde(flatten)]
    pub vulnerability: Vulnerability,
    pub statement: String,
    pub expired_at: NaiveDate,
}

/// One image of the version: its counts, what blocks it, what was let
/// through, or why it could not be scanned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImageReport {
    pub module: String,
    pub name: String,
    pub image: String,
    pub counts: Counts,
    pub blocking: Vec<Vulnerability>,
    pub allowed: Vec<Excepted>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The version's scan, as written into the release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub format: u32,
    pub version: String,
    pub scanner: String,
    pub scanned_at: String,
    pub mode: Mode,
    pub threshold: Severity,
    /// Findings at or above the threshold not let through, over all images.
    pub blocking: usize,
    pub expired_exceptions: Vec<Allowed>,
    pub images: Vec<ImageReport>,
}

impl Report {
    /// Why the version may not be published; empty when it may.
    pub fn refusals(&self) -> Vec<String> {
        let mut out = Vec::new();
        for e in &self.expired_exceptions {
            out.push(format!(
                "the allowlist's exception for {} expired on {}: look at it again",
                e.id, e.expired_at
            ));
        }
        for i in &self.images {
            if let Some(error) = &i.error {
                out.push(format!("{}/{}: not scanned: {error}", i.module, i.name));
            }
            for v in &i.blocking {
                out.push(format!(
                    "{}/{}: {} {} in {} {}{}",
                    i.module,
                    i.name,
                    v.severity.name(),
                    v.id,
                    v.package,
                    v.installed,
                    v.fixed
                        .as_deref()
                        .map(|f| format!(" (fixed in {f})"))
                        .unwrap_or_else(|| " (no fix yet)".into())
                ));
            }
        }
        out
    }
}

/// Scan every image of `version` under `policy` at `now`. An image is
/// read once whatever the number of modules naming its digest. A scanner
/// failure is the image's `error`, never a silent pass.
pub fn scan(
    scanner: &dyn Scanner,
    policy: &Policy,
    version: &PlatformVersion,
    now: DateTime<Utc>,
) -> Report {
    let mut by_digest: BTreeMap<String, Result<Vec<Vulnerability>, String>> = BTreeMap::new();
    let mut images = Vec::new();
    let mut blocking = 0;
    for (module, m) in &version.modules {
        for (name, image) in &m.images {
            let digest = image.rsplit_once('@').map_or(image.as_str(), |(_, d)| d);
            let found = by_digest
                .entry(digest.to_string())
                .or_insert_with(|| scanner.scan(image));
            let mut report = ImageReport {
                module: module.clone(),
                name: name.clone(),
                image: image.clone(),
                counts: Counts::default(),
                blocking: Vec::new(),
                allowed: Vec::new(),
                error: None,
            };
            match found {
                Err(e) => report.error = Some(e.clone()),
                Ok(found) => {
                    for v in found {
                        report.counts.add(v.severity);
                        if v.severity < policy.threshold {
                            continue;
                        }
                        match policy.allowlist.get(&v.id) {
                            Some(a) => report.allowed.push(Excepted {
                                vulnerability: v.clone(),
                                statement: a.statement.clone(),
                                expired_at: a.expired_at,
                            }),
                            None => report.blocking.push(v.clone()),
                        }
                    }
                }
            }
            blocking += report.blocking.len();
            images.push(report);
        }
    }
    Report {
        format: 1,
        version: version.version.to_string(),
        scanner: scanner.describe(),
        scanned_at: now.to_rfc3339_opts(SecondsFormat::Secs, true),
        mode: policy.mode,
        threshold: policy.threshold,
        blocking,
        expired_exceptions: policy.allowlist.expired.clone(),
        images,
    }
}

/// Trivy, run as its pinned image under Docker or as a binary.
#[derive(Debug, Clone)]
pub struct Trivy {
    /// The program and the arguments before Trivy's own `image …`.
    prefix: Vec<String>,
    /// Environment given to the program (the registry's credentials).
    env: Vec<(String, String)>,
    image_ref: String,
    image_sources: Option<String>,
}

impl Trivy {
    /// Trivy's image `image` (by digest) under Docker, its database in the
    /// volume (or folder) `cache`. With `docker_socket`, Trivy reads an
    /// image the local Docker holds by that digest before the registry.
    /// With `host_network`, it reaches a registry on this host (the
    /// development emulator).
    pub fn in_docker(
        image: &str,
        cache: &str,
        docker_socket: Option<PathBuf>,
        host_network: bool,
    ) -> Self {
        let mut prefix: Vec<String> = ["docker", "run", "--rm"].map(String::from).to_vec();
        prefix.extend(["-v".into(), format!("{cache}:/root/.cache/trivy")]);
        let image_sources = docker_socket.as_ref().map(|_| "docker,remote".to_string());
        if let Some(socket) = docker_socket {
            prefix.extend([
                "-v".into(),
                format!("{}:/var/run/docker.sock:ro", socket.display()),
            ]);
        }
        if host_network {
            prefix.extend(["--network".into(), "host".into()]);
        }
        Self {
            prefix,
            env: Vec::new(),
            image_ref: image.into(),
            image_sources,
        }
    }

    /// The Trivy binary at `program`, its own cache and image sources.
    pub fn binary(program: &str) -> Self {
        Self {
            prefix: vec![program.into()],
            env: Vec::new(),
            image_ref: String::new(),
            image_sources: None,
        }
    }

    /// `--add-host NAME:ADDRESS` for Trivy's container (the development
    /// emulator's registry name, which only this host's tools resolve).
    pub fn with_host(mut self, name_and_address: &str) -> Self {
        if !self.image_ref.is_empty() {
            self.prefix
                .extend(["--add-host".into(), name_and_address.to_string()]);
        }
        self
    }

    /// The registry's user and password (ECR's), handed over in the
    /// environment, never on a command line; `insecure` for a plain-HTTP
    /// registry (the development emulator).
    pub fn with_registry(mut self, user: &str, password: &str, insecure: bool) -> Self {
        self.env.push(("TRIVY_USERNAME".into(), user.into()));
        self.env.push(("TRIVY_PASSWORD".into(), password.into()));
        if insecure {
            self.env.push(("TRIVY_INSECURE".into(), "true".into()));
        }
        self
    }

    /// The command that scans `image`: program, arguments and the
    /// environment's names (the values go in the process's environment).
    pub fn command(&self, image: &str) -> (String, Vec<String>) {
        let mut args: Vec<String> = self.prefix[1..].to_vec();
        if !self.image_ref.is_empty() {
            // `-e NAME` alone: Docker takes the value from its own
            // environment, so no secret is on a command line.
            for (name, _) in &self.env {
                args.extend(["-e".into(), name.clone()]);
            }
            args.push(self.image_ref.clone());
        }
        args.extend(
            [
                "image",
                "--quiet",
                "--scanners",
                "vuln",
                "--format",
                "json",
                "--timeout",
                "20m",
            ]
            .map(String::from),
        );
        if let Some(sources) = &self.image_sources {
            args.extend(["--image-src".into(), sources.clone()]);
        }
        args.push(image.into());
        (self.prefix[0].clone(), args)
    }
}

impl Scanner for Trivy {
    fn describe(&self) -> String {
        if self.image_ref.is_empty() {
            format!("trivy ({})", self.prefix[0])
        } else {
            format!("trivy ({})", self.image_ref)
        }
    }

    fn scan(&self, image: &str) -> Result<Vec<Vulnerability>, String> {
        let (program, args) = self.command(image);
        let out = Command::new(&program)
            .args(&args)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .output()
            .map_err(|e| format!("could not run {program}: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let last: Vec<&str> = err.lines().rev().take(3).collect();
            return Err(format!(
                "Trivy failed ({}): {}",
                out.status,
                last.into_iter().rev().collect::<Vec<_>>().join(" / ")
            ));
        }
        parse_trivy(&out.stdout)
    }
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
