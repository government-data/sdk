use super::*;

fn install(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("agent-doctor-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("core/certs")).unwrap();
    std::fs::create_dir_all(root.join("core/ca")).unwrap();
    root
}

#[test]
fn a_name_that_does_not_resolve_says_how_to_put_it_right() {
    let root = install("names");
    std::fs::write(
        root.join("core/.env"),
        "APP_DOMAIN=localhost\nINTERNAL_DOMAIN=qd-doctor-nowhere.invalid\n",
    )
    .unwrap();
    let f = names(&root);
    assert_eq!(f[0].outcome, Outcome::Pass, "{f:?}");
    assert_eq!(f[1].outcome, Outcome::Fail);
    assert!(f[1].detail.contains("DNS"), "{}", f[1].detail);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_self_signed_web_certificate_fails_and_the_cas_passes() {
    use rcgen::{BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair};
    let root = install("web");
    let core = root.join("core");
    std::fs::write(core.join(".env"), "QD_TLS_MODE=file\n").unwrap();
    let own_key = KeyPair::generate().unwrap();
    let own = CertificateParams::new(vec!["qd.test".into()])
        .unwrap()
        .self_signed(&own_key)
        .unwrap();
    std::fs::write(core.join("certs/local.crt"), own.pem()).unwrap();
    assert_eq!(web_certificate(&root).outcome, Outcome::Fail);
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "inst CA");
    ca.distinguished_name = dn;
    std::fs::write(
        core.join("ca/ca.crt"),
        ca.self_signed(&ca_key).unwrap().pem(),
    )
    .unwrap();
    let issuer = rcgen::Issuer::new(ca, ca_key);
    let leaf_key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["qd.test".into()])
        .unwrap()
        .signed_by(&leaf_key, &issuer)
        .unwrap();
    std::fs::write(core.join("certs/local.crt"), leaf.pem()).unwrap();
    let f = web_certificate(&root);
    assert_eq!(f.outcome, Outcome::Pass);
    assert!(f.detail.contains("installation's CA"), "{}", f.detail);
    std::fs::write(core.join(".env"), "QD_TLS_MODE=acme\n").unwrap();
    assert_eq!(web_certificate(&root).outcome, Outcome::Pass);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_report_is_a_line_a_finding() {
    let text = report(&[
        finding("domain", Outcome::Pass, "qd.test resolves"),
        finding("modules", Outcome::Fail, "bi is exited"),
    ]);
    assert_eq!(
        text,
        "PASS  domain: qd.test resolves\nFAIL  modules: bi is exited\n"
    );
}

#[test]
fn a_withdrawn_or_unsupported_version_warns_with_where_to_go() {
    let root = install("support");
    let paths = Paths::under(&root);
    assert_eq!(support(&paths).outcome, Outcome::Pass, "no state file yet");
    let write = |json: &str| {
        std::fs::create_dir_all(paths.state_file().parent().unwrap()).unwrap();
        std::fs::write(paths.state_file(), json).unwrap();
    };
    write(
        r#"{"phase": "idle", "installed_version": "1.4.0",
              "support": {"status": "supported", "until": "2027-06-30"}}"#,
    );
    let f = support(&paths);
    assert_eq!(f.outcome, Outcome::Pass);
    assert!(
        f.detail.contains("supported until 2027-06-30"),
        "{}",
        f.detail
    );
    write(
        r#"{"phase": "idle", "installed_version": "1.4.0",
              "support": {"status": "withdrawn", "reason": "loses rows", "update_to": "1.4.2"}}"#,
    );
    let f = support(&paths);
    assert_eq!(f.outcome, Outcome::Warn);
    assert!(
        f.detail.contains("withdrawn") && f.detail.contains("loses rows"),
        "{}",
        f.detail
    );
    assert!(f.detail.contains("update to 1.4.2"), "{}", f.detail);
    write(
        r#"{"phase": "idle", "installed_version": "1.4.0",
              "support": {"status": "unsupported", "until": "2026-12-01"}}"#,
    );
    let f = support(&paths);
    assert_eq!(f.outcome, Outcome::Warn);
    assert!(
        f.detail.contains("no supported version is offered"),
        "{}",
        f.detail
    );
    let _ = std::fs::remove_dir_all(root);
}
