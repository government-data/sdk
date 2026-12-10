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
fn security_upgrades_are_counted_from_apts_simulation() {
    let sim = "NOTE: This is only a simulation!\n\
Inst libc6 [2.36-9+deb12u3] (2.36-9+deb12u4 Debian-Security:12/stable-security [amd64])\n\
Inst tzdata [2024a-0+deb12u1] (2025b-0+deb12u1 Debian:12.11/stable [all])\n\
Inst openssl [3.0.13-0ubuntu3] (3.0.13-0ubuntu3.5 Ubuntu:24.04/noble-updates, Ubuntu:24.04/noble-security [amd64])\n\
Conf libc6 (2.36-9+deb12u4 Debian-Security:12/stable-security [amd64])\n";
    assert_eq!(security_upgrades(sim), 2);
    assert_eq!(security_upgrades(""), 0);
}

#[test]
fn a_pending_reboot_or_security_update_warns_for_it_never_fails() {
    let root = std::env::temp_dir().join(format!("agent-doctor-host-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("var/run")).unwrap();

    let f = host_updates(&root, Some(0));
    assert_eq!(
        (f[0].outcome, f[1].outcome),
        (Outcome::Pass, Outcome::Pass),
        "{f:?}"
    );
    assert!(f[1].detail.contains("your IT's process"), "{}", f[1].detail);

    std::fs::write(
        root.join("var/run/reboot-required"),
        "*** System restart required ***\n",
    )
    .unwrap();
    std::fs::write(
        root.join("var/run/reboot-required.pkgs"),
        "linux-image-6.8.0-50-generic\nlibc6\nlibc6\n",
    )
    .unwrap();
    let f = host_updates(&root, Some(3));
    assert_eq!(f[0].outcome, Outcome::Warn);
    assert!(
        f[0].detail.contains("libc6, linux-image-6.8.0-50-generic") && f[0].detail.contains("IT"),
        "{}",
        f[0].detail
    );
    assert_eq!(f[1].outcome, Outcome::Warn);
    assert!(
        f[1].detail
            .starts_with("3 OS security update(s) waiting, for IT")
            && !f[1].detail.contains("unattended")
            && !f[1].detail.contains("install.sh"),
        "{}",
        f[1].detail
    );
    let f = host_updates(&root, None);
    assert_eq!(f[1].outcome, Outcome::Pass);
    assert!(f.iter().all(|f| f.outcome != Outcome::Fail));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn docker_out_of_the_supported_range_warns() {
    let ok = docker_versions(Some("29.10.0"), Some("5.8.0"));
    assert_eq!(ok.outcome, Outcome::Pass, "{}", ok.detail);
    assert_eq!(
        docker_versions(Some("29.4.1"), Some("v5.1.3")).outcome,
        Outcome::Pass
    );
    let old = docker_versions(Some("28.5.2"), Some("5.8.0"));
    assert_eq!(old.outcome, Outcome::Warn);
    assert!(
        old.detail
            .contains("Docker Engine 28.5.2 is older than the supported 29.4.1"),
        "{}",
        old.detail
    );
    let low = docker_versions(Some("29.3.9"), Some("5.1.2"));
    assert_eq!(low.outcome, Outcome::Warn);
    assert!(
        low.detail.contains("Compose plugin 5.1.2"),
        "{}",
        low.detail
    );
    let next = docker_versions(Some("30.0.1"), Some("5.8.0"));
    assert_eq!(next.outcome, Outcome::Warn);
    assert!(
        next.detail.contains("not of the supported major 29"),
        "{}",
        next.detail
    );
    let gone = docker_versions(None, Some("5.8.0"));
    assert_eq!(gone.outcome, Outcome::Warn);
    let odd = docker_versions(Some("dev"), Some("5.8.0"));
    assert_eq!(odd.outcome, Outcome::Warn);
}

#[test]
fn the_supported_docker_is_the_one_docker_apt_sh_pins() {
    let sh = include_str!("../../../packaging/docker-apt.sh");
    let value = |key: &str| {
        sh.lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .unwrap_or_else(|| panic!("{key} not in docker-apt.sh"))
            .trim()
            .to_string()
    };
    assert_eq!(value("DOCKER_FLOOR_ENGINE"), DOCKER_FLOOR_ENGINE);
    assert_eq!(value("DOCKER_FLOOR_COMPOSE"), DOCKER_FLOOR_COMPOSE);
    let major = |v: String| v.split('.').next().unwrap().parse::<u64>().unwrap();
    assert_eq!(major(value("DOCKER_ENGINE_VERSION")), DOCKER_ENGINE_MAJOR);
    assert_eq!(major(value("DOCKER_COMPOSE_VERSION")), DOCKER_COMPOSE_MAJOR);
    assert_eq!(major(value("DOCKER_FLOOR_ENGINE")), DOCKER_ENGINE_MAJOR);
    assert_eq!(major(value("DOCKER_FLOOR_COMPOSE")), DOCKER_COMPOSE_MAJOR);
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
