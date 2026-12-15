//! The agent's renewal of its enrolment certificate, without a service.

use super::*;
use std::time::Duration;
use x509_cert::builder::{Builder, CertificateBuilder, Profile};
use x509_cert::der::EncodePem;
use x509_cert::serial_number::SerialNumber;
use x509_cert::time::Validity;

/// A self-signed certificate of installation `id`, valid for `days`
/// from now: only its bounds and name matter here.
fn cert(id: &str, days: u64) -> String {
    let key = SigningKey::from_bytes(&[7u8; 32].into()).unwrap();
    let spki = x509_cert::spki::SubjectPublicKeyInfoOwned::from_key(*key.verifying_key()).unwrap();
    CertificateBuilder::new(
        Profile::Root,
        SerialNumber::from(1u32),
        Validity::from_now(Duration::from_secs(days * 86_400)).unwrap(),
        crate::enrol::installation_subject(id).unwrap(),
        spki,
        &key,
    )
    .unwrap()
    .build::<DerSignature>()
    .unwrap()
    .to_pem(LineEnding::LF)
    .unwrap()
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("agent-renew-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn installed(name: &str, days: u64) -> Paths {
    let paths = Paths::under(&dir(name));
    std::fs::create_dir_all(paths.certificate().parent().unwrap()).unwrap();
    std::fs::write(paths.certificate(), cert("inst-0042", days)).unwrap();
    paths
}

#[test]
fn due_at_two_thirds_of_its_life() {
    let h = held(&cert("inst-0042", 90)).unwrap();
    assert_eq!(h.installation, "inst-0042");
    assert_eq!(h.not_after - h.not_before, 90 * 86_400);
    assert_eq!(h.due_at(), h.not_before + 60 * 86_400);
}

#[test]
fn nothing_before_due_and_nothing_without_a_service() {
    let paths = installed("due", 90);
    let h = held(&std::fs::read_to_string(paths.certificate()).unwrap()).unwrap();
    assert_eq!(
        renew_if_due(&paths, h.not_before + 86_400, false),
        Ok(Renewed::NotDue(h.due_at()))
    );
    // Due (or forced), but an offline enrolment has no service to ask.
    assert_eq!(
        renew_if_due(&paths, h.due_at(), false),
        Ok(Renewed::NoService)
    );
    assert_eq!(
        renew_if_due(&paths, h.not_before, true),
        Ok(Renewed::NoService)
    );
    assert!(!next_key_file(&paths).exists());
}

#[test]
fn a_failure_waits_an_hour_unless_asked() {
    let paths = installed("retry", 90);
    let h = held(&std::fs::read_to_string(paths.certificate()).unwrap()).unwrap();
    std::fs::write(service_url_file(&paths), "http://service.invalid\n").unwrap();
    std::fs::write(
        paths.private_key(),
        SigningKey::from_bytes(&[8u8; 32].into())
            .unwrap()
            .to_pkcs8_pem(LineEnding::LF)
            .unwrap()
            .as_bytes(),
    )
    .unwrap();
    let now = h.due_at();
    let mut failed = None;
    round(&paths, now, &mut failed);
    assert_eq!(failed, Some(now));
    // The new key waits for the retry; the current pair is untouched.
    assert!(next_key_file(&paths).exists());
    let before = std::fs::read(paths.certificate()).unwrap();
    round(&paths, now + 60, &mut failed);
    assert_eq!(failed, Some(now), "not tried again within the hour");
    round(&paths, now + RETRY_SECS, &mut failed);
    assert_eq!(failed, Some(now + RETRY_SECS));
    assert_eq!(std::fs::read(paths.certificate()).unwrap(), before);
}

#[test]
fn a_new_certificate_must_be_for_the_new_key_and_last_longer() {
    let current = held(&cert("inst-0042", 90)).unwrap();
    let ours = SigningKey::from_bytes(&[7u8; 32].into()).unwrap();
    let other = SigningKey::from_bytes(&[6u8; 32].into()).unwrap();
    assert!(check_new(&cert("inst-0042", 91), &ours, &current).is_ok());
    assert!(check_new(&cert("inst-0042", 91), &other, &current).is_err());
    assert!(check_new(&cert("inst-0043", 91), &ours, &current).is_err());
    assert!(check_new(&cert("inst-0042", 89), &ours, &current).is_err());
}
