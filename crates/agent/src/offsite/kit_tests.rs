//! The recovery kit written on one server and taken on another.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};

use super::super::{key_or_new, lake_file, target_file, write_secret, State, Target, Which};
use super::*;

fn root(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("agent-kit-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A master: installed, its core's .env, the agent's internal files of a
/// CA, a key and the lake's target.
fn master(name: &str) -> (Paths, String) {
    let paths = Paths::under(&root(name));
    let record = paths.installed_record();
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(
        &record,
        r#"{"version":"1.4.21","modules":{"core":{"version":"1.4.20","images":{}}},"order":["core"]}"#,
    )
    .unwrap();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(paths.config_file(), "installation = \"qd-inst-1\"\n").unwrap();
    let core = paths.install_dir().join("core");
    std::fs::create_dir_all(&core).unwrap();
    std::fs::write(
        core.join(".env"),
        "INTERNAL_DOMAIN=qd-master\nAPP_DOMAIN=qd.test\nQD_CORE_ADDRESS=10.80.0.10\n",
    )
    .unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "qd-inst-1");
    let ca = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["updater".to_string()])
        .unwrap()
        .signed_by(&key, &ca)
        .unwrap();
    for (file, text) in [
        (paths.internal_ca(), ca.pem()),
        (paths.internal_certificate(), leaf.pem()),
        (paths.internal_private_key(), key.serialize_pem()),
    ] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    key_or_new(&paths).unwrap();
    let mut t = Target::new(super::super::lake::BUCKET, "lake-id", "lake-secret-xyz");
    t.endpoint = Some("https://lake-1".into());
    t.connect = Some("10.80.0.11:443".into());
    t.tls_dir = Some(paths.internal_ca().parent().unwrap().to_path_buf());
    write_secret(&lake_file(&paths), t.to_toml().as_bytes()).unwrap();
    (paths, ca.pem())
}

#[test]
fn a_kit_carries_the_key_the_lakes_target_and_the_certificate_and_is_0600() {
    let (paths, ca) = master("export");
    let out = paths.config_dir().join("..").join("kit.toml");
    let out = out.to_string_lossy().into_owned();
    let lines = export(&paths, &out).unwrap();
    assert!(
        lines
            .iter()
            .all(|l| !l.contains("lake-secret-xyz") && !l.contains("qdbk1:")),
        "{lines:?}"
    );
    let meta = std::fs::metadata(&out).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    let kit = Kit::parse(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(kit.installation, "qd-inst-1");
    assert_eq!(
        (kit.machine_name.as_str(), kit.domain.as_str()),
        ("qd-master", "qd.test")
    );
    assert_eq!(kit.platform, "1.4.21");
    assert_eq!(kit.ca_sha256, ca_sha256(&ca).unwrap());
    let lake = kit.lake.as_ref().unwrap();
    assert_eq!(lake.connect.as_deref(), Some("10.80.0.11:443"));
    assert_eq!(lake.tls_dir, None);
    assert!(!format!("{kit:?}").contains("lake-secret-xyz"));
    // Remembered: the doctor's check reaches the same.
    let state = State::load(&paths);
    let e = state.kit.unwrap();
    assert_eq!(e.fingerprint, current_fingerprint(&paths).unwrap());
    assert!(e.certificate_until.is_some());
    // Never written over.
    assert!(export(&paths, &out).unwrap_err().contains("exists"));
}

#[test]
fn a_new_server_takes_the_kit_with_its_tls_files_and_refuses_another_installations() {
    let (old, _) = master("old");
    let out = old.config_dir().join("..").join("kit.toml");
    let out = out.to_string_lossy().into_owned();
    export(&old, &out).unwrap();
    let new = Paths::under(&root("new"));
    std::fs::create_dir_all(new.config_dir()).unwrap();
    let lines = import(&new, &out, false).unwrap();
    assert!(
        lines.iter().all(|l| !l.contains("lake-secret-xyz")),
        "{lines:?}"
    );
    let t = Which::Lake.load(&new).unwrap().unwrap();
    assert_eq!(t.tls_dir.as_deref(), Some(tls_dir(&new).as_path()));
    assert_eq!(t.access_key_id, "lake-id");
    for f in ["ca.pem", "certificate.pem", "private-key.pem"] {
        let m = std::fs::metadata(tls_dir(&new).join(f)).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600, "{f}");
    }
    assert_eq!(
        BackupKey::load(&key_file(&new)).unwrap(),
        BackupKey::load(&key_file(&old)).unwrap()
    );
    assert!(imported_file(&new).is_file());
    assert!(!target_file(&new).exists());
    // Again: the same key is no change.
    import(&new, &out, false).unwrap();
    // Another key here: refused without --replace.
    std::fs::remove_file(key_file(&new)).unwrap();
    key_or_new(&new).unwrap();
    assert!(import(&new, &out, false).unwrap_err().contains("--replace"));
    // Another installation's server.
    let other = Paths::under(&root("other"));
    std::fs::create_dir_all(other.config_dir()).unwrap();
    std::fs::write(other.config_file(), "installation = \"qd-inst-2\"\n").unwrap();
    let e = import(&other, &out, false).unwrap_err();
    assert!(e.contains("qd-inst-1") || e.contains("installation"), "{e}");
}

#[test]
fn an_altered_ca_or_no_target_is_not_a_kit() {
    let (paths, _) = master("altered");
    let kit = make(&paths).unwrap();
    let mut bad = kit.clone();
    bad.ca_sha256 = "00".repeat(32);
    assert!(Kit::parse(&bad.to_text().unwrap())
        .unwrap_err()
        .contains("altered"));
    let mut none = kit.clone();
    none.lake = None;
    assert!(Kit::parse(&none.to_text().unwrap())
        .unwrap_err()
        .contains("no target"));
    assert!(Kit::parse("format = 1\n").is_err());
}

#[test]
fn a_kit_whose_certificate_is_no_longer_the_agents_must_be_written_again() {
    let (paths, _) = master("reissued");
    let out = paths.config_dir().join("..").join("kit.toml");
    export(&paths, &out.to_string_lossy()).unwrap();
    let e = State::load(&paths).kit.unwrap();
    let serial = e.certificate_serial.clone().unwrap();
    assert_eq!(Some(serial.clone()), agent_serial(&paths));
    let now = chrono::Utc::now();
    assert_eq!(
        super::super::doctor::kit_finding(&paths, now).outcome,
        crate::doctor::Outcome::Pass
    );
    // The agent's certificate signed again (a restore from that kit).
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["updater".to_string()])
        .unwrap()
        .signed_by(&key, &ca)
        .unwrap();
    std::fs::write(paths.internal_certificate(), leaf.pem()).unwrap();
    let f = super::super::doctor::kit_finding(&paths, now);
    assert_eq!(f.outcome, crate::doctor::Outcome::Warn);
    assert!(
        f.detail.contains(&serial) && f.detail.contains("qd backup kit --out"),
        "{f:?}"
    );
    // The summary a new server keeps names the kit's certificate.
    let new = Paths::under(&root("reissued-new"));
    std::fs::create_dir_all(new.config_dir()).unwrap();
    import(&new, &out.to_string_lossy(), false).unwrap();
    let summary: serde_json::Value =
        serde_json::from_slice(&std::fs::read(imported_file(&new)).unwrap()).unwrap();
    assert_eq!(summary["certificate_serial"], serial.as_str());
}
