//! Publishing into a store in memory, signed by a test key: no bucket, no
//! KMS.

mod common;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use chrono::{TimeZone, Utc};
use index_model::{installation_hash, Channel, IndexKey};
use p256::ecdsa::signature::hazmat::PrehashSigner;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::{EncodePublicKey, LineEnding};

use common::dir;
use sdk_cli::publish::images::Registry;
use sdk_cli::publish::input::{parse, Release};
use sdk_cli::publish::scan::{Allowlist, Mode, Policy, Scanner, Severity, Vulnerability};
use sdk_cli::publish::withdraw::{support, withdraw};
use sdk_cli::publish::{publish, DigestSigner, Scanning, Store};

/// The release bucket in memory. `race` is served as the index from the
/// second read on, as if another publication came in between.
#[derive(Default)]
struct Memory {
    objects: RefCell<BTreeMap<String, Vec<u8>>>,
    race: RefCell<Option<(Vec<u8>, Vec<u8>)>>,
    index_reads: Cell<u32>,
}

impl Store for Memory {
    fn get_if_exists(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        if key == "index/stable.json" {
            self.index_reads.set(self.index_reads.get() + 1);
        }
        if let Some((json, sig)) = self.race.borrow().as_ref() {
            if self.index_reads.get() > 1 && key.starts_with("index/stable.json") {
                return Ok(Some(if key.ends_with(".sig") { sig } else { json }.clone()));
            }
        }
        Ok(self.objects.borrow().get(key).cloned())
    }

    fn put(&self, key: &str, body: Vec<u8>, _: &str) -> Result<(), String> {
        self.objects.borrow_mut().insert(key.into(), body);
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.objects.borrow_mut().remove(key);
        Ok(())
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>, String> {
        let o = self.objects.borrow();
        Ok(o.keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect())
    }
}

/// The installations' registry: every image of [`release`] is there, and
/// the digests in `missing` are not.
#[derive(Default)]
struct Ecr {
    missing: Vec<String>,
    asked: RefCell<Vec<(String, String, String)>>,
}

const REGISTRY: &str = "1.dkr.ecr.us-east-1.amazonaws.com";

impl Registry for Ecr {
    fn host(&self) -> Result<String, String> {
        Ok(REGISTRY.into())
    }

    fn has_image(&self, id: &str, repository: &str, digest: &str) -> Result<bool, String> {
        self.asked
            .borrow_mut()
            .push((id.into(), repository.into(), digest.into()));
        Ok(!self.missing.iter().any(|d| d == digest))
    }
}

/// A scanner that finds the same vulnerabilities in every image.
struct Findings(Vec<Vulnerability>);

impl Scanner for Findings {
    fn describe(&self) -> String {
        "test".into()
    }

    fn scan(&self, _: &str) -> Result<Vec<Vulnerability>, String> {
        Ok(self.0.clone())
    }
}

fn scanning(found: Vec<Vulnerability>, mode: Mode) -> Scanning<'static> {
    Scanning {
        scanner: Box::leak(Box::new(Findings(found))),
        policy: Box::leak(Box::new(Policy {
            mode,
            threshold: Severity::Critical,
            allowlist: Allowlist::default(),
        })),
        report_file: None,
    }
}

/// A scan that finds nothing.
fn clean() -> Scanning<'static> {
    scanning(Vec::new(), Mode::Enforce)
}

fn critical() -> Vec<Vulnerability> {
    vec![Vulnerability {
        id: "CVE-2026-0001".into(),
        severity: Severity::Critical,
        package: "openssl".into(),
        installed: "3.0.1".into(),
        fixed: None,
    }]
}

struct TestSigner(SigningKey);

impl DigestSigner for TestSigner {
    fn sign_digest(&self, digest: &[u8; 32]) -> Result<Vec<u8>, String> {
        let s: Signature = self.0.sign_prehash(digest).map_err(|e| e.to_string())?;
        Ok(s.to_der().as_bytes().to_vec())
    }
}

fn signer(seed: u8) -> TestSigner {
    TestSigner(SigningKey::from_bytes(&[seed; 32].into()).unwrap())
}

fn key(seed: u8) -> IndexKey {
    let pem = signer(seed)
        .0
        .verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .unwrap();
    IndexKey::from_public_key_pem(&pem).unwrap()
}

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Platform version `version` with core at it and a package of
/// `bytes`.
fn release(version: &str, bytes: &[u8]) -> Release {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = dir(&format!("publish-{version}-{n}"));
    std::fs::write(d.join("qd.tar.gz"), bytes).unwrap();
    let text = format!(
        r#"
version = "{version}"
upgrade_from = ">=1.3.0, <{version}"
[rollout]
percent = 0
pilots = ["inst-0001"]
[modules.core]
version = "{version}"
package = "qd.tar.gz"
[modules.core.images]
api = "1.dkr.ecr.us-east-1.amazonaws.com/government-data/core/api@sha256:{DIGEST}"
"#
    );
    let r = parse(&text, &d).unwrap();
    std::fs::remove_dir_all(d).unwrap();
    r
}

fn at(minute: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 21, 12, minute, 0).unwrap()
}

fn stored_index(m: &Memory) -> index_model::Index {
    let o = m.objects.borrow();
    let sig = String::from_utf8(o["index/stable.json.sig"].clone()).unwrap();
    index_model::verify(&o["index/stable.json"], &sig, &key(1)).unwrap()
}

#[test]
fn the_first_publication_writes_sequence_1_that_an_agent_verifies() {
    let m = Memory::default();
    let done = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap();
    assert_eq!(done.sequence, 1);
    assert_eq!(done.uploaded, ["packages/core/1.4.0.tar.gz"]);
    assert_eq!(m.objects.borrow()["packages/core/1.4.0.tar.gz"], b"p");
    let index = stored_index(&m);
    assert_eq!((index.sequence, index.channel), (1, Channel::Stable));
    assert_eq!(index.published_at, "2026-11-21T12:00:00Z");
    // The pilot is offered it; the index names no installation.
    let offered = index.offer(&"1.3.0".parse().unwrap(), "inst-0001").unwrap();
    assert_eq!(offered.version.to_string(), "1.4.0");
    assert_eq!(offered.rollout.pilots, [installation_hash("inst-0001")]);
}

#[test]
fn the_next_publication_adds_a_version_with_the_next_sequence() {
    let m = Memory::default();
    publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap();
    let done = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.5.0", b"q"),
        at(1),
    )
    .unwrap();
    assert_eq!(done.sequence, 2);
    let versions: Vec<_> = stored_index(&m)
        .versions
        .iter()
        .map(|v| v.version.to_string())
        .collect();
    assert_eq!(versions, ["1.4.0", "1.5.0"]);
    // The same version again is refused, and nothing changes.
    let before = m.objects.borrow().clone();
    let err = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.5.0", b"q"),
        at(2),
    )
    .unwrap_err();
    assert!(err.contains("already in index/stable.json"), "{err}");
    assert_eq!(*m.objects.borrow(), before);
}

#[test]
fn a_package_already_there_is_kept_and_other_bytes_under_its_key_refused() {
    let m = Memory::default();
    m.put("packages/core/1.4.0.tar.gz", b"p".to_vec(), "")
        .unwrap();
    let done = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap();
    assert_eq!((done.uploaded.len(), done.kept.len()), (0, 1));

    let m = Memory::default();
    m.put("packages/core/1.4.0.tar.gz", b"other".to_vec(), "")
        .unwrap();
    let err = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap_err();
    assert!(err.contains("already holds another package"), "{err}");
    assert!(!m.objects.borrow().contains_key("index/stable.json"));
}

#[test]
fn a_signature_that_does_not_verify_writes_no_index() {
    let m = Memory::default();
    let err = publish(
        &m,
        &signer(2),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap_err();
    assert!(err.contains("does not verify"), "{err}");
    assert!(!m.objects.borrow().contains_key("index/stable.json"));
}

#[test]
fn a_published_index_that_does_not_verify_or_an_invalid_version_is_refused() {
    let m = Memory::default();
    publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap();
    m.objects
        .borrow_mut()
        .get_mut("index/stable.json")
        .unwrap()
        .push(b' ');
    let err = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.5.0", b"q"),
        at(1),
    )
    .unwrap_err();
    assert!(err.contains("does not verify"), "{err}");

    let m = Memory::default();
    let mut r = release("1.4.0", b"p");
    let module = r.version.modules.get_mut("core").unwrap();
    module
        .images
        .insert("web".into(), "government-data/web:latest".into());
    let err = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        r,
        at(0),
    )
    .unwrap_err();
    assert!(err.contains("not pinned by digest"), "{err}");
    assert!(m.objects.borrow().is_empty(), "nothing is written");
}

#[test]
fn a_publication_that_came_in_between_stops_this_one() {
    let other = Memory::default();
    publish(
        &other,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap();
    let o = other.objects.borrow();
    let m = Memory::default();
    *m.race.borrow_mut() = Some((
        o["index/stable.json"].clone(),
        o["index/stable.json.sig"].clone(),
    ));
    let err = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.5.0", b"q"),
        at(1),
    )
    .unwrap_err();
    assert!(err.contains("reached sequence 1 while writing 1"), "{err}");
    assert!(!m.objects.borrow().contains_key("index/stable.json"));
}

#[test]
fn every_image_must_be_in_the_installations_registry_before_anything_is_written() {
    let m = Memory::default();
    let ecr = Ecr::default();
    publish(
        &m,
        &signer(1),
        &ecr,
        clean(),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap();
    assert_eq!(
        ecr.asked.borrow()[0],
        (
            "1".to_string(),
            "government-data/core/api".to_string(),
            format!("sha256:{DIGEST}")
        )
    );

    let m = Memory::default();
    let missing = Ecr {
        missing: vec![format!("sha256:{DIGEST}")],
        ..Ecr::default()
    };
    let err = publish(
        &m,
        &signer(1),
        &missing,
        clean(),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap_err();
    assert!(
        err.contains("core/api") && err.contains("not in its repository"),
        "{err}"
    );
    assert!(
        m.objects.borrow().is_empty(),
        "nothing is uploaded or signed"
    );

    let mut r = release("1.4.0", b"p");
    let api = r.version.modules.get_mut("core").unwrap();
    api.images.insert(
        "web".into(),
        format!("2.dkr.ecr.us-east-1.amazonaws.com/government-data/core/web@sha256:{DIGEST}"),
    );
    let err = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        r,
        at(0),
    )
    .unwrap_err();
    assert!(err.contains(&format!("is not in {REGISTRY}")), "{err}");
    assert!(m.objects.borrow().is_empty());
}

/// A package whose `module.yaml` is `manifest`.
fn package_with(manifest: &str) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut b = tar::Builder::new(gz);
    let mut h = tar::Header::new_gnu();
    h.set_size(manifest.len() as u64);
    h.set_mode(0o644);
    h.set_cksum();
    b.append_data(&mut h, "module.yaml", manifest.as_bytes())
        .unwrap();
    b.into_inner().unwrap().finish().unwrap()
}

/// A report of an invented installation, with its agent and channel.
fn report(m: &Memory, installation: &str, at: &str, agent: &str, channel: Option<&str>) {
    let mut r = serde_json::json!({"format": 1, "installation": installation, "agent": agent,
        "kind": "updated", "version": "1.3.0", "from": "1.2.0", "at": at, "detail": ""});
    if let Some(c) = channel {
        r["channel"] = c.into();
    }
    m.objects.borrow_mut().insert(
        format!("reports/{installation}/{at}-updated-1.3.0.json"),
        serde_json::to_vec(&r).unwrap(),
    );
}

const NEEDS_NEW_AGENT: &str = "name: core\nversion: 1.4.0\nsecrets: { generate: [{ name: k }] }\n";

fn publish_with(m: &Memory, manifest: &str, min_agent: Option<&str>) -> Vec<String> {
    let mut r = release("1.4.0", &package_with(manifest));
    r.min_agent = min_agent.map(|v| semver::Version::parse(v).unwrap());
    let done = publish(
        m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        r,
        at(0),
    )
    .unwrap();
    assert_eq!(done.sequence, 1, "published either way");
    done.warnings
}

#[test]
fn a_package_that_needs_a_newer_agent_than_the_channel_has_warns() {
    let m = Memory::default();
    // inst-a's newest report is 0.1.0; inst-b follows another channel.
    report(&m, "inst-a", "20261120T000000Z", "0.2.0", None);
    report(&m, "inst-a", "20261121T000000Z", "0.1.0", None);
    report(&m, "inst-b", "20261121T000000Z", "0.0.9", Some("patch"));
    report(&m, "inst-c", "20261121T000000Z", "0.2.0", Some("stable"));
    let w = publish_with(&m, NEEDS_NEW_AGENT, None);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        w[0].contains("needs agent 0.2.0") && w[0].contains("has agent 0.1.0"),
        "{w:?}"
    );
    assert!(w[0].contains("2 installations"), "{w:?}");
}

#[test]
fn an_agent_as_new_as_needed_or_no_need_does_not_warn() {
    let m = Memory::default();
    report(&m, "inst-c", "20261121T000000Z", "0.2.0", Some("stable"));
    assert!(publish_with(&m, NEEDS_NEW_AGENT, None).is_empty());
    let m = Memory::default();
    report(&m, "inst-a", "20261121T000000Z", "0.1.0", None);
    assert!(publish_with(&m, "name: core\nversion: 1.4.0\n", None).is_empty());
    // Nothing reported and no minimum: nothing is known, nothing warns.
    assert!(publish_with(&Memory::default(), NEEDS_NEW_AGENT, None).is_empty());
}

#[test]
fn a_configured_minimum_counts_as_the_oldest_agent() {
    let w = publish_with(&Memory::default(), NEEDS_NEW_AGENT, Some("0.1.0"));
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("min_agent 0.1.0"), "{w:?}");
    assert!(publish_with(&Memory::default(), NEEDS_NEW_AGENT, Some("0.2.0")).is_empty());
}

/// engine-trino and query-trino at 1.5.0, query-trino requiring
/// `trino-cluster` 484 of engine-trino, mirroring Trino at `engine` and
/// `worker`.
fn trino_release(engine: char, worker: char) -> Release {
    let d = dir(&format!("publish-trino-{engine}{worker}"));
    let provider = "name: engine-trino\nversion: 0.1.0\nprovides:\n  capabilities:\n    \
                    - { name: trino-cluster, version: 484, protocols: [trino-http] }\n";
    let consumer = "name: query-trino\nversion: 0.1.0\nrequires:\n  capabilities:\n    \
                    - { name: trino-cluster, version: 484, protocols: [trino-http] }\n";
    std::fs::write(d.join("e.tar.gz"), package_with(provider)).unwrap();
    std::fs::write(d.join("q.tar.gz"), package_with(consumer)).unwrap();
    let digest = |c: char| std::iter::repeat_n(c, 64).collect::<String>();
    let text = format!(
        r#"
version = "1.5.0"
upgrade_from = ">=1.3.0, <1.5.0"
[rollout]
percent = 0
[modules.engine-trino]
version = "0.1.0"
package = "e.tar.gz"
provides = ["trino-cluster"]
[modules.engine-trino.images]
trino = "{REGISTRY}/government-data/engine-trino/trino@sha256:{}"
[modules.query-trino]
version = "0.1.0"
package = "q.tar.gz"
requires = ["trino-cluster"]
[modules.query-trino.images]
trino = "{REGISTRY}/government-data/query-trino/trino@sha256:{}"
"#,
        digest(engine),
        digest(worker)
    );
    let r = parse(&text, &d).unwrap();
    std::fs::remove_dir_all(d).unwrap();
    r
}

#[test]
fn a_requirer_mirroring_another_digest_of_its_provider_s_image_is_refused() {
    let m = Memory::default();
    let err = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        trino_release('a', 'b'),
        at(0),
    )
    .unwrap_err();
    assert!(
        err.contains("query-trino requires trino-cluster 484 of engine-trino"),
        "{err}"
    );
    assert!(m.objects.borrow().is_empty(), "nothing written");
    let done = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        trino_release('a', 'a'),
        at(1),
    )
    .unwrap();
    assert_eq!(done.sequence, 1);
}

#[test]
fn a_critical_finding_refuses_before_anything_is_written_and_a_clean_scan_is_reported() {
    let m = Memory::default();
    let err = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        scanning(critical(), Mode::Enforce),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap_err();
    assert!(
        err.contains("image scan") && err.contains("core/api: CRITICAL CVE-2026-0001"),
        "{err}"
    );
    assert!(
        m.objects.borrow().is_empty(),
        "nothing is uploaded or signed"
    );

    let done = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap();
    let report = done.scan.unwrap();
    assert_eq!((report.blocking, report.images.len()), (0, 1));
    let stored: serde_json::Value =
        serde_json::from_slice(&m.objects.borrow()["reports/1.4.0/image-scan.json"]).unwrap();
    assert_eq!(stored["images"][0]["name"], "api");
    assert_eq!(stored["threshold"], "CRITICAL");
}

#[test]
fn in_warn_mode_a_finding_is_a_warning_and_off_scans_nothing() {
    let m = Memory::default();
    let done = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        scanning(critical(), Mode::Warn),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap();
    assert!(
        done.warnings
            .iter()
            .any(|w| w.starts_with("scan: core/api: CRITICAL")),
        "{:?}",
        done.warnings
    );
    assert_eq!(done.scan.unwrap().blocking, 1);

    let m = Memory::default();
    let done = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        scanning(critical(), Mode::Off),
        &key(1),
        Channel::Stable,
        release("1.4.0", b"p"),
        at(0),
    )
    .unwrap();
    assert!(done.scan.is_none());
    assert!(!m
        .objects
        .borrow()
        .contains_key("reports/1.4.0/image-scan.json"));
}

/// Platform version `version` with the core at it and docs at `docs`: a
/// docs left unchanged shares its package with the version before.
fn with_docs(version: &str, docs: &str) -> Release {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = dir(&format!("withdraw-{version}-{n}"));
    std::fs::write(d.join("core.tar.gz"), format!("core {version}")).unwrap();
    std::fs::write(d.join("docs.tar.gz"), format!("docs {docs}")).unwrap();
    let text = format!(
        r#"
version = "{version}"
upgrade_from = ">=1.3.0, <{version}"
[rollout]
percent = 100
[modules.core]
version = "{version}"
package = "core.tar.gz"
[modules.core.images]
api = "1.dkr.ecr.us-east-1.amazonaws.com/government-data/core/api@sha256:{DIGEST}"
[modules.docs]
version = "{docs}"
package = "docs.tar.gz"
[modules.docs.images]
web = "1.dkr.ecr.us-east-1.amazonaws.com/government-data/docs/web@sha256:{DIGEST}"
"#
    );
    let r = parse(&text, &d).unwrap();
    std::fs::remove_dir_all(d).unwrap();
    r
}

fn put(m: &dyn Store, r: Release, minute: u32) {
    publish(
        m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        r,
        at(minute),
    )
    .unwrap();
}

#[test]
fn a_withdrawn_version_stays_listed_paused_and_is_never_offered_nor_published_again() {
    let m = Memory::default();
    put(&m, with_docs("1.4.0", "0.8.0"), 0);
    put(&m, with_docs("1.4.1", "0.8.0"), 1);
    let v141: semver::Version = "1.4.1".parse().unwrap();
    let err = withdraw(
        &m,
        &signer(1),
        &key(1),
        Channel::Stable,
        &v141,
        " ",
        false,
        at(2),
    )
    .unwrap_err();
    assert!(err.contains("--reason"), "{err}");

    let done = withdraw(
        &m,
        &signer(1),
        &key(1),
        Channel::Stable,
        &v141,
        "loses rows",
        false,
        at(2),
    )
    .unwrap();
    assert_eq!(done.sequence, Some(3));
    assert!(done.purged.is_empty() && done.offered == 1);
    let index = stored_index(&m);
    let entry = index.versions.iter().find(|v| v.version == v141).unwrap();
    assert!(entry.paused);
    let w = entry.withdrawn.as_ref().unwrap();
    assert_eq!(
        (w.at.as_str(), w.reason.as_str()),
        ("2026-11-21T12:02:00Z", "loses rows")
    );
    assert_eq!(
        index
            .offer(&"1.3.0".parse().unwrap(), "inst-1")
            .unwrap()
            .version
            .to_string(),
        "1.4.0"
    );
    // Its packages are still there without --purge.
    assert!(m
        .objects
        .borrow()
        .contains_key("packages/core/1.4.1.tar.gz"));

    // Published again: refused, naming the withdrawal.
    let err = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        with_docs("1.4.1", "0.8.0"),
        at(3),
    )
    .unwrap_err();
    assert!(
        err.contains("withdrawn") && err.contains("loses rows"),
        "{err}"
    );
    // Withdrawn again without --purge: refused, nothing written.
    let err = withdraw(
        &m,
        &signer(1),
        &key(1),
        Channel::Stable,
        &v141,
        "x",
        false,
        at(3),
    )
    .unwrap_err();
    assert!(err.contains("already withdrawn"), "{err}");
    assert_eq!(stored_index(&m).sequence, 3);
    // An unknown version.
    let err = withdraw(
        &m,
        &signer(1),
        &key(1),
        Channel::Stable,
        &"9.9.9".parse().unwrap(),
        "x",
        false,
        at(3),
    )
    .unwrap_err();
    assert!(err.contains("not in index/stable.json"), "{err}");
}

#[test]
fn purging_deletes_only_the_packages_no_offered_version_names() {
    let m = Memory::default();
    put(&m, with_docs("1.4.0", "0.8.0"), 0);
    put(&m, with_docs("1.4.1", "0.8.0"), 1);
    put(&m, with_docs("1.4.2", "0.8.1"), 2);
    let v: semver::Version = "1.4.1".parse().unwrap();
    let done = withdraw(
        &m,
        &signer(1),
        &key(1),
        Channel::Stable,
        &v,
        "r",
        true,
        at(3),
    )
    .unwrap();
    assert_eq!(done.purged, ["packages/core/1.4.1.tar.gz"]);
    assert_eq!(done.shared, ["packages/docs/0.8.0.tar.gz"]);
    let o = m.objects.borrow().clone();
    assert!(!o.contains_key("packages/core/1.4.1.tar.gz"));
    assert!(
        o.contains_key("packages/docs/0.8.0.tar.gz")
            && o.contains_key("packages/core/1.4.0.tar.gz")
    );

    // 1.4.0 withdrawn later, purged by a second run: docs 0.8.0 is named
    // by no version still offered now.
    let v140: semver::Version = "1.4.0".parse().unwrap();
    withdraw(
        &m,
        &signer(1),
        &key(1),
        Channel::Stable,
        &v140,
        "r",
        false,
        at(4),
    )
    .unwrap();
    let done = withdraw(
        &m,
        &signer(1),
        &key(1),
        Channel::Stable,
        &v140,
        "r",
        true,
        at(5),
    )
    .unwrap();
    assert_eq!(done.sequence, None, "already withdrawn: only purged");
    assert_eq!(done.purged.len(), 2);
    assert!(!m
        .objects
        .borrow()
        .contains_key("packages/docs/0.8.0.tar.gz"));
    assert_eq!(stored_index(&m).sequence, 5);
}

#[test]
fn support_sets_and_clears_the_last_day() {
    let m = Memory::default();
    put(&m, with_docs("1.4.0", "0.8.0"), 0);
    let v: semver::Version = "1.4.0".parse().unwrap();
    let s = |until| support(&m, &signer(1), &key(1), Channel::Stable, &v, until, at(1));
    assert!(s(Some("2027-02-30")).unwrap_err().contains("YYYY-MM-DD"));
    assert_eq!(s(Some("2027-06-30")).unwrap(), Some(2));
    assert_eq!(s(Some("2027-06-30")).unwrap(), None, "unchanged");
    let index = stored_index(&m);
    assert_eq!(
        index.versions[0].supported_until.as_deref(),
        Some("2027-06-30")
    );
    assert_eq!(s(None).unwrap(), Some(3));
    assert_eq!(stored_index(&m).versions[0].supported_until, None);
}

#[test]
fn the_agent_a_version_ships_is_uploaded_under_its_sha256_and_named_in_the_index() {
    let d = dir("publish-agent");
    std::fs::write(d.join("qd.tar.gz"), b"p").unwrap();
    std::fs::write(d.join("agent"), b"agent binary").unwrap();
    let text = format!(
        r#"
version = "1.4.0"
upgrade_from = ">=1.3.0, <1.4.0"
[rollout]
percent = 100
[modules.core]
version = "1.4.0"
package = "qd.tar.gz"
[modules.core.images]
api = "1.dkr.ecr.us-east-1.amazonaws.com/government-data/core/api@sha256:{DIGEST}"
[agent]
version = "0.26.0"
[agent.binaries]
x86_64 = "agent"
"#
    );
    let r = parse(&text, &d).unwrap();
    std::fs::remove_dir_all(d).unwrap();
    let m = Memory::default();
    let done = publish(
        &m,
        &signer(1),
        &Ecr::default(),
        clean(),
        &key(1),
        Channel::Stable,
        r,
        at(0),
    )
    .unwrap();
    let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b"agent binary"));
    let key_of = format!("agents/x86_64/{sha}");
    assert_eq!(
        done.uploaded,
        ["packages/core/1.4.0.tar.gz", key_of.as_str()]
    );
    assert_eq!(m.objects.borrow()[&key_of], b"agent binary");
    let index = stored_index(&m);
    let agent = index.versions[0].agent.as_ref().unwrap();
    assert_eq!(agent.version.to_string(), "0.26.0");
    assert_eq!(agent.binaries["x86_64"].key, key_of);
    assert_eq!(agent.binaries["x86_64"].sha256, sha);
}

// --- the release origin's move (decision 0032) ---

fn pem(seed: u8) -> String {
    signer(seed)
        .0
        .verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .unwrap()
}

fn new_origin(key: Option<u8>) -> index_model::ReleaseOrigin {
    index_model::ReleaseOrigin::from_legacy(&legacy_origin(key))
}

fn legacy_origin(key: Option<u8>) -> index_model::Origin {
    index_model::Origin {
        region: "eu-west-1".into(),
        bucket: "gd-releases-222222222222".into(),
        trust_anchor_arn: "arn:aws:rolesanywhere:eu-west-1:222222222222:trust-anchor/t".into(),
        profile_arn: "arn:aws:rolesanywhere:eu-west-1:222222222222:profile/p".into(),
        role_arn: "arn:aws:iam::222222222222:role/gd-installation".into(),
        index_key: key.map(pem),
        at: String::new(),
        note: "new account".into(),
    }
}

#[test]
fn a_move_is_announced_only_once_the_new_origin_verifies_with_its_key() {
    use sdk_cli::publish::origin::{announce, cancel};
    let old = Memory::default();
    put(&old, with_docs("1.4.0", "0.8.0"), 0);
    put(&old, with_docs("1.4.1", "0.8.0"), 1);
    // The new origin, signed by its own key (seed 2), lists 1.4.1 only.
    let new = Memory::default();
    publish(
        &new,
        &signer(2),
        &Ecr::default(),
        clean(),
        &key(2),
        Channel::Stable,
        with_docs("1.4.1", "0.8.0"),
        at(2),
    )
    .unwrap();
    let empty = Memory::default();
    let err = announce(
        &old,
        &signer(1),
        &key(1),
        Channel::Stable,
        new_origin(Some(2)),
        Some(&empty),
        at(3),
    )
    .unwrap_err();
    assert!(err.contains("has no index/stable.json"), "{err}");
    // Announced with the current key while it signs with another: refused.
    let err = announce(
        &old,
        &signer(1),
        &key(1),
        Channel::Stable,
        new_origin(None),
        Some(&new),
        at(3),
    )
    .unwrap_err();
    assert!(err.contains("the new origin"), "{err}");
    assert_eq!(stored_index(&old).sequence, 2, "nothing written");

    let done = announce(
        &old,
        &signer(1),
        &key(1),
        Channel::Stable,
        new_origin(Some(2)),
        Some(&new),
        at(3),
    )
    .unwrap();
    assert_eq!(done.sequence, Some(3));
    assert_eq!(done.new_sequence, Some(1));
    assert_eq!(done.missing, vec!["1.4.0".to_string()]);
    // Signed by the current key: what installations trust today.
    let index = stored_index(&old);
    let moved = index.moved_to.clone().unwrap();
    assert_eq!(moved.bucket, "gd-releases-222222222222");
    assert_eq!(moved.at, "2026-11-21T12:03:00Z");
    assert_eq!(moved.fingerprint(), done.fingerprint);
    // Again: unchanged. Publishing at the old origin keeps the move.
    let again = announce(
        &old,
        &signer(1),
        &key(1),
        Channel::Stable,
        new_origin(Some(2)),
        Some(&new),
        at(4),
    )
    .unwrap();
    assert_eq!(again.sequence, None);
    put(&old, with_docs("1.4.2", "0.8.0"), 5);
    assert_eq!(stored_index(&old).moved_to, Some(moved));
    // Cancelled: the next index has none; cancelled twice: unchanged.
    assert_eq!(
        cancel(&old, &signer(1), &key(1), Channel::Stable, at(6)).unwrap(),
        Some(5)
    );
    assert_eq!(stored_index(&old).moved_to, None);
    assert_eq!(
        cancel(&old, &signer(1), &key(1), Channel::Stable, at(7)).unwrap(),
        None
    );
    // Without the probe (the publisher's credentials do not reach it).
    let blind = announce(
        &old,
        &signer(1),
        &key(1),
        Channel::Stable,
        new_origin(None),
        None,
        at(8),
    )
    .unwrap();
    assert_eq!((blind.sequence, blind.new_sequence), (Some(6), None));
}

/// A move to an HTTPS origin and a generic registry (decision 0033): written
/// as `moved_to_origin` only (agents of 0032 keep reading this origin),
/// carried by later publications, taken back by cancel.
#[test]
fn a_generic_move_is_written_in_its_own_field() {
    use sdk_cli::publish::origin::{announce, cancel};
    let old = Memory::default();
    put(&old, with_docs("1.4.0", "0.8.0"), 0);
    let new = Memory::default();
    put(&new, with_docs("1.4.0", "0.8.0"), 0);
    let target = index_model::ReleaseOrigin {
        url: "https://releases.example.org/qd".into(),
        auth: "none".into(),
        registry: "registry.example.org:5000/qd".into(),
        registry_auth: String::new(),
        registry_username: String::new(),
        region: None,
        endpoint: None,
        roles_anywhere: None,
        index_key: None,
        at: String::new(),
        note: "off AWS".into(),
    };
    let done = announce(
        &old,
        &signer(1),
        &key(1),
        Channel::Stable,
        target.clone(),
        Some(&new),
        at(2),
    )
    .unwrap();
    let index = stored_index(&old);
    assert_eq!(index.moved_to, None);
    let m = index.moved_to_origin.clone().unwrap();
    assert!(m.same_place(&target));
    assert_eq!(m.fingerprint(), done.fingerprint);
    // An agent of decision 0032 reads this index (no moved_to for it).
    let bytes = old
        .objects
        .borrow()
        .get("index/stable.json")
        .cloned()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(v.get("moved_to").is_none());
    put(&old, with_docs("1.4.1", "0.8.0"), 3);
    assert_eq!(stored_index(&old).moved_to_origin, Some(m));
    // An unusable kind is refused before anything is signed.
    let mut bad = target.clone();
    bad.auth = "roles-anywhere".into();
    assert!(announce(&old, &signer(1), &key(1), Channel::Stable, bad, None, at(5)).is_err());
    assert_eq!(
        cancel(&old, &signer(1), &key(1), Channel::Stable, at(6)).unwrap(),
        Some(4)
    );
    let after = stored_index(&old);
    assert_eq!((after.moved_to, after.moved_to_origin), (None, None));
}

/// A release published into a directory tree (`dir:`): the layout a static
/// server serves, read back and verified as an agent does.
#[test]
fn a_release_published_into_a_directory_is_the_bucket_s_layout() {
    use sdk_cli::publish::stores::{DirStore, Prefixed};
    let root = std::env::temp_dir().join(format!("qsdk-dir-publish-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let tree = Prefixed::new(DirStore::new(&root), "qd");
    put(&tree, with_docs("1.4.0", "0.8.0"), 0);
    let index = std::fs::read(root.join("qd/index/stable.json")).unwrap();
    let sig = std::fs::read_to_string(root.join("qd/index/stable.json.sig")).unwrap();
    let i = index_model::verify(&index, &sig, &key(1)).unwrap();
    for m in i.versions[0].modules.values() {
        assert!(
            root.join("qd").join(&m.package.key).exists(),
            "{}",
            m.package.key
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}
