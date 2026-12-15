use std::cell::RefCell;

use chrono::TimeZone;
use index_model::{Module, Package, Rollout};

use super::*;

fn day(text: &str) -> NaiveDate {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
}

fn vuln(id: &str, severity: Severity) -> Vulnerability {
    Vulnerability {
        id: id.into(),
        severity,
        package: "openssl".into(),
        installed: "3.0.1".into(),
        fixed: Some("3.0.2".into()),
    }
}

/// Answers each digest with its findings, or an error; counts the scans.
struct Fake {
    found: BTreeMap<String, Result<Vec<Vulnerability>, String>>,
    asked: RefCell<Vec<String>>,
}

impl Scanner for Fake {
    fn describe(&self) -> String {
        "fake".into()
    }

    fn scan(&self, image: &str) -> Result<Vec<Vulnerability>, String> {
        self.asked.borrow_mut().push(image.into());
        let digest = image.rsplit_once('@').unwrap().1;
        self.found.get(digest).cloned().unwrap_or(Ok(Vec::new()))
    }
}

const R: &str = "1.dkr.ecr.us-east-1.amazonaws.com/government-data";

fn version(images: &[(&str, &str, &str)]) -> PlatformVersion {
    let mut modules: BTreeMap<String, Module> = BTreeMap::new();
    for (module, name, digest) in images {
        modules
            .entry(module.to_string())
            .or_insert_with(|| Module {
                version: "1.0.0".parse().unwrap(),
                images: BTreeMap::new(),
                package: Package {
                    key: format!("packages/{module}/1.0.0.tar.gz"),
                    sha256: "0".repeat(64),
                },
                provides: Vec::new(),
                requires: Vec::new(),
            })
            .images
            .insert(
                name.to_string(),
                format!("{R}/{module}/{name}@sha256:{digest}"),
            );
    }
    PlatformVersion {
        version: "1.4.0".parse().unwrap(),
        upgrade_from: ">=1.3.0".parse().unwrap(),
        reversible: true,
        urgent: false,
        paused: false,
        rollout: Rollout {
            pilots: Vec::new(),
            percent: 0,
        },
        modules,
        notes: String::new(),
        supported_until: None,
        withdrawn: None,
        agent: None,
    }
}

fn policy(threshold: Severity, allowlist: &str) -> Policy {
    Policy {
        mode: Mode::Enforce,
        threshold,
        allowlist: Allowlist::parse(allowlist, day("2026-12-09")).unwrap(),
    }
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
}

#[test]
fn trivys_json_reads_as_findings_each_once() {
    let json = br#"{"Results":[
      {"Target":"debian","Vulnerabilities":[
        {"VulnerabilityID":"CVE-1","PkgName":"zlib1g","InstalledVersion":"1.2","FixedVersion":"","Severity":"CRITICAL"},
        {"VulnerabilityID":"CVE-2","PkgName":"perl","InstalledVersion":"5","FixedVersion":"5.1","Severity":"HIGH"}]},
      {"Target":"usr/bin/x","Vulnerabilities":[
        {"VulnerabilityID":"CVE-1","PkgName":"zlib1g","InstalledVersion":"1.2","Severity":"CRITICAL"},
        {"VulnerabilityID":"GHSA-x","PkgName":"lib","InstalledVersion":"1","Severity":"weird"}]},
      {"Target":"node-pkg"}]}"#;
    let v = parse_trivy(json).unwrap();
    assert_eq!(v.len(), 3, "{v:?}");
    let one = v.iter().find(|v| v.id == "CVE-1").unwrap();
    assert_eq!(
        (one.severity, one.fixed.as_deref()),
        (Severity::Critical, None)
    );
    let two = v.iter().find(|v| v.id == "CVE-2").unwrap();
    assert_eq!(two.fixed.as_deref(), Some("5.1"));
    assert_eq!(
        v.iter().find(|v| v.id == "GHSA-x").unwrap().severity,
        Severity::Unknown
    );
    // An image with nothing found has no Results at all.
    assert!(parse_trivy(br#"{"SchemaVersion":2}"#).unwrap().is_empty());
    assert!(parse_trivy(b"not json").is_err());
}

#[test]
fn the_allowlist_needs_a_reason_and_an_expiry_and_keeps_the_expired_apart() {
    let today = day("2026-12-09");
    let text = "vulnerabilities:\n  - id: CVE-1\n    statement: not reached\n    expired_at: 2026-12-09\n  - id: CVE-2\n    statement: old\n    expired_at: 2026-12-08T00:00:00Z\nmisconfigurations: []\n";
    let a = Allowlist::parse(text, today).unwrap();
    assert_eq!(a.entries.len(), 1, "the last day still counts");
    assert_eq!(a.entries[0].id, "CVE-1");
    assert_eq!(a.expired.len(), 1);
    assert_eq!(a.expired[0].expired_at, day("2026-12-08"));

    let no_reason = "vulnerabilities:\n  - id: CVE-1\n    expired_at: 2027-01-01\n";
    let e = Allowlist::parse(no_reason, today).unwrap_err();
    assert!(e.contains("no statement"), "{e}");
    let no_expiry = "vulnerabilities:\n  - id: CVE-1\n    statement: x\n";
    let e = Allowlist::parse(no_expiry, today).unwrap_err();
    assert!(e.contains("no expired_at"), "{e}");
    let bad_day = "vulnerabilities:\n  - id: CVE-1\n    statement: x\n    expired_at: soon\n";
    assert!(Allowlist::parse(bad_day, today).is_err());
    let twice = "vulnerabilities:\n  - {id: CVE-1, statement: x, expired_at: 2027-01-01}\n  - {id: CVE-1, statement: y, expired_at: 2027-01-01}\n";
    let e = Allowlist::parse(twice, today).unwrap_err();
    assert!(e.contains("twice"), "{e}");
    assert_eq!(Allowlist::parse("", today).unwrap(), Allowlist::default());
}

#[test]
fn a_critical_finding_refuses_and_lower_ones_are_only_counted() {
    let v = version(&[("core", "api", "aa"), ("core", "web", "bb")]);
    let fake = Fake {
        found: BTreeMap::from([
            (
                "sha256:aa".to_string(),
                Ok(vec![
                    vuln("CVE-H", Severity::High),
                    vuln("CVE-L", Severity::Low),
                ]),
            ),
            (
                "sha256:bb".to_string(),
                Ok(vec![vuln("CVE-C", Severity::Critical)]),
            ),
        ]),
        asked: RefCell::default(),
    };
    let r = scan(&fake, &policy(Severity::Critical, ""), &v, now());
    assert_eq!(r.blocking, 1);
    let api = r.images.iter().find(|i| i.name == "api").unwrap();
    assert_eq!((api.counts.high, api.counts.low), (1, 1));
    assert!(api.blocking.is_empty());
    let refusals = r.refusals();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert!(
        refusals[0].contains("core/web: CRITICAL CVE-C in openssl 3.0.1 (fixed in 3.0.2)"),
        "{}",
        refusals[0]
    );

    // A lower threshold blocks the HIGH one too.
    let r = scan(&fake, &policy(Severity::High, ""), &v, now());
    assert_eq!(r.blocking, 2);
}

#[test]
fn the_allowlist_lets_a_finding_through_and_an_expired_entry_refuses() {
    let v = version(&[("core", "web", "bb")]);
    let fake = Fake {
        found: BTreeMap::from([(
            "sha256:bb".to_string(),
            Ok(vec![vuln("CVE-C", Severity::Critical)]),
        )]),
        asked: RefCell::default(),
    };
    let allow = "vulnerabilities:\n  - id: CVE-C\n    statement: the web serves static files only\n    expired_at: 2027-01-31\n";
    let r = scan(&fake, &policy(Severity::Critical, allow), &v, now());
    assert_eq!(r.blocking, 0);
    assert!(r.refusals().is_empty(), "{:?}", r.refusals());
    assert_eq!(
        r.images[0].allowed[0].statement,
        "the web serves static files only"
    );

    let expired = "vulnerabilities:\n  - id: CVE-C\n    statement: was fine\n    expired_at: 2026-12-01\n  - id: CVE-GONE\n    statement: fixed long ago\n    expired_at: 2026-11-01\n";
    let r = scan(&fake, &policy(Severity::Critical, expired), &v, now());
    assert_eq!(r.blocking, 1, "an expired entry lets nothing through");
    let refusals = r.refusals().join("\n");
    assert!(
        refusals.contains("CVE-GONE expired on 2026-11-01"),
        "{refusals}"
    );
    assert!(
        refusals.contains("CVE-C expired on 2026-12-01"),
        "{refusals}"
    );
}

#[test]
fn a_digest_is_scanned_once_and_a_scanner_failure_refuses() {
    let v = version(&[
        ("lake-rustfs", "gate", "tt"),
        ("observability", "gate", "tt"),
        ("docs", "web", "dd"),
    ]);
    let fake = Fake {
        found: BTreeMap::from([("sha256:dd".to_string(), Err("no such image".to_string()))]),
        asked: RefCell::default(),
    };
    let r = scan(&fake, &policy(Severity::Critical, ""), &v, now());
    assert_eq!(fake.asked.borrow().len(), 2, "{:?}", fake.asked.borrow());
    assert_eq!(r.images.len(), 3);
    let refusals = r.refusals();
    assert_eq!(refusals, ["docs/web: not scanned: no such image"]);
}

#[test]
fn the_report_is_json_with_counts_by_image() {
    let v = version(&[("core", "api", "aa")]);
    let fake = Fake {
        found: BTreeMap::from([(
            "sha256:aa".to_string(),
            Ok(vec![vuln("CVE-H", Severity::High)]),
        )]),
        asked: RefCell::default(),
    };
    let r = scan(&fake, &policy(Severity::Critical, ""), &v, now());
    let json: serde_json::Value = serde_json::to_value(&r).unwrap();
    assert_eq!(json["version"], "1.4.0");
    assert_eq!(json["threshold"], "CRITICAL");
    assert_eq!(json["mode"], "enforce");
    assert_eq!(json["scanned_at"], "2026-12-09T12:00:00Z");
    assert_eq!(json["images"][0]["counts"]["high"], 1);
    assert_eq!(
        json["images"][0]["image"],
        format!("{R}/core/api@sha256:aa")
    );
    assert!(json["images"][0].get("error").is_none());
    assert_eq!(report_key("1.4.0"), "reports/1.4.0/image-scan.json");
}

#[test]
fn trivy_in_docker_takes_the_credentials_from_the_environment_only() {
    let t = Trivy::in_docker(
        TRIVY_IMAGE,
        CACHE_VOLUME,
        Some("/var/run/docker.sock".into()),
        false,
    )
    .with_registry("AWS", "s3cret", false);
    let (program, args) = t.command("r/x@sha256:aa");
    assert_eq!(program, "docker");
    let line = args.join(" ");
    assert!(!line.contains("s3cret"), "{line}");
    assert!(
        line.contains("-e TRIVY_USERNAME -e TRIVY_PASSWORD"),
        "{line}"
    );
    assert!(
        line.contains(&format!("-v {CACHE_VOLUME}:/root/.cache/trivy")),
        "{line}"
    );
    assert!(
        line.contains("/var/run/docker.sock:/var/run/docker.sock:ro"),
        "{line}"
    );
    assert!(
        line.ends_with(&format!(
            "{TRIVY_IMAGE} image --quiet --scanners vuln --format json --timeout 20m --image-src docker,remote r/x@sha256:aa"
        )),
        "{line}"
    );
    assert!(TRIVY_IMAGE.contains("@sha256:"));

    let (program, args) = Trivy::binary("/opt/trivy")
        .with_registry("AWS", "p", true)
        .command("r/x@sha256:aa");
    assert_eq!(program, "/opt/trivy");
    assert_eq!(args[0], "image");
    assert!(!args.join(" ").contains(" -e "));
}

#[test]
fn severities_and_modes_parse() {
    assert_eq!(Severity::parse("high").unwrap(), Severity::High);
    assert!(Severity::Critical > Severity::High);
    assert!(Severity::parse("severe").is_err());
    assert_eq!(Mode::parse("warn").unwrap(), Mode::Warn);
    assert!(Mode::parse("loud").is_err());
}

#[test]
fn the_release_allowlist_parses_and_every_entry_ends_within_90_days_of_its_writing() {
    // packaging/scan-allowlist.yaml, the release's exceptions: well formed,
    // each id once, a statement each, and none further than 90 days past
    // the day it was last reviewed (2026-12-10), so they come back.
    let text = include_str!("../../../../packaging/scan-allowlist.yaml");
    let reviewed = day("2026-12-10");
    let a = Allowlist::parse(text, reviewed).unwrap();
    assert!(a.expired.is_empty());
    assert!(!a.entries.is_empty());
    for e in &a.entries {
        assert!(
            (e.expired_at - reviewed).num_days() <= 90,
            "{} expires {} (more than 90 days)",
            e.id,
            e.expired_at
        );
    }
}
