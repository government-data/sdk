//! `qsdk ca init` (decision 0035): the installations' CA certificate,
//! self-signed by the CA's key, a KMS key that never leaves KMS. Roles
//! Anywhere's trust anchor takes the certificate; the enrolment service
//! and `qsdk sign-enrolment --kms` sign with the same key.

use std::str::FromStr;
use std::time::Duration;

use p256::pkcs8::LineEnding;
use x509_cert::builder::{Builder, CertificateBuilder, Profile};
use x509_cert::der::EncodePem;
use x509_cert::name::Name;
use x509_cert::time::Validity;

use crate::pki::{new_serial, public_key_info, BuilderSigner, CaSigner};

/// How long the CA certificate lasts when `--days` is not given: ten years.
pub const DEFAULT_DAYS: u32 = 3650;

/// The CA certificate, PEM, named `CN=<name>`, for `days` days.
pub fn init(signer: &dyn CaSigner, name: &str, days: u32) -> Result<String, String> {
    if name.trim().is_empty() || name.contains([',', '+', '=', '"', '\\', '<', '>', ';']) {
        return Err(format!(
            "--name {name:?}: letters, digits, spaces, '-' and '.'"
        ));
    }
    if days == 0 {
        return Err("--days must be at least 1".into());
    }
    let subject = Name::from_str(&format!("CN={name}")).map_err(|e| e.to_string())?;
    let validity = Validity::from_now(Duration::from_secs(u64::from(days) * 86_400))
        .map_err(|e| e.to_string())?;
    let builder_signer = BuilderSigner::new(signer);
    let fail = |e: x509_cert::builder::Error| match builder_signer.error.borrow().as_ref() {
        Some(why) => format!("could not sign the CA certificate: {why}"),
        None => format!("could not build the CA certificate: {e}"),
    };
    let certificate = CertificateBuilder::new(
        Profile::Root,
        new_serial()?,
        validity,
        subject,
        public_key_info(signer.public_key())?,
        &builder_signer,
    )
    .map_err(fail)?
    .build::<p256::ecdsa::DerSignature>()
    .map_err(fail)?;
    certificate
        .to_pem(LineEnding::LF)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pki::{new_key, Ca, LocalKey};

    #[test]
    fn a_ca_is_self_signed_and_signs_installations() {
        let key = new_key();
        let pem = init(
            &LocalKey(key.clone()),
            "government-data installations CA",
            30,
        )
        .unwrap();
        let ca = Ca::from_pem(&pem, Box::new(LocalKey(key))).unwrap();
        assert_eq!(
            ca.subject().to_string(),
            "CN=government-data installations CA"
        );
        assert_eq!(ca.certificate.tbs_certificate.issuer, *ca.subject());
        let exts = ca.certificate.tbs_certificate.extensions.clone().unwrap();
        assert!(exts.iter().any(|e| e.extn_id
            == x509_cert::der::oid::db::rfc5280::ID_CE_BASIC_CONSTRAINTS
            && e.critical));
        assert!(init(&LocalKey(new_key()), "a,b", 1).is_err());
        assert!(init(&LocalKey(new_key()), "x", 0).is_err());
    }
}
