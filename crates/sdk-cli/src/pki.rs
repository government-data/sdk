//! The installations' CA and what it signs (decision 0001): keys are ECDSA
//! P-256, a certificate's subject is OU `installation` and CN the
//! installation's id. The CA's key is a [`CaSigner`]: a PEM key read where
//! it is kept, offline ([`LocalKey`]), or an AWS KMS key that never leaves
//! KMS ([`KmsKey`], decision 0035).

use std::cell::RefCell;
use std::path::Path;

use aws_client::kms::Kms;
use p256::ecdsa::signature::{Keypair, Signer};
use p256::ecdsa::{DerSignature, Signature, SigningKey, VerifyingKey};
use p256::pkcs8::DecodePublicKey;
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use x509_cert::certificate::Certificate;
use x509_cert::der::oid::db::rfc4519;
use x509_cert::der::{DecodePem, Tag, Tagged};
use x509_cert::name::Name;
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::SubjectPublicKeyInfoOwned;
use x509_cert::spki::{AlgorithmIdentifierOwned, DynSignatureAlgorithmIdentifier};

// The installation's subject and the key and file helpers are the agent's
// (`qd enrol`, decision 0008): one definition for what is enrolled and
// what is signed.
pub use agent::enrol::{
    installation_subject, signing_key_from_pem, write_private, write_replacing, INSTALLATION_OU,
};

/// What signs for the CA: its public key, and a DER ECDSA-SHA256
/// signature of a message.
pub trait CaSigner {
    fn public_key(&self) -> &VerifyingKey;
    fn sign(&self, message: &[u8]) -> Result<DerSignature, String>;
}

/// A CA key in a PEM file.
pub struct LocalKey(pub SigningKey);

/// The key is never printed.
impl std::fmt::Debug for LocalKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalKey").finish_non_exhaustive()
    }
}

impl CaSigner for LocalKey {
    fn public_key(&self) -> &VerifyingKey {
        self.0.verifying_key()
    }
    fn sign(&self, message: &[u8]) -> Result<DerSignature, String> {
        Ok(self.0.sign(message))
    }
}

/// A CA key in AWS KMS (ECC_NIST_P256, SIGN_VERIFY): KMS signs the
/// message's SHA-256 (`MessageType=DIGEST`); the key never leaves it.
#[derive(Debug)]
pub struct KmsKey {
    kms: Kms,
    key: VerifyingKey,
}

impl KmsKey {
    /// The key, its public half read from KMS once.
    pub fn open(kms: Kms) -> Result<Self, String> {
        let der = kms.public_key().map_err(|e| e.to_string())?;
        let key = VerifyingKey::from_public_key_der(&der)
            .map_err(|_| "the KMS key is not an ECC_NIST_P256 key".to_string())?;
        Ok(Self { kms, key })
    }
}

impl CaSigner for KmsKey {
    fn public_key(&self) -> &VerifyingKey {
        &self.key
    }
    fn sign(&self, message: &[u8]) -> Result<DerSignature, String> {
        let digest: [u8; 32] = Sha256::digest(message).into();
        let der = self.kms.sign_digest(&digest).map_err(|e| e.to_string())?;
        let sig = Signature::from_der(&der).map_err(|_| "KMS's signature is not DER ECDSA")?;
        // Low S, as most verifiers prefer; both verify.
        let sig = sig.normalize_s().unwrap_or(sig);
        {
            use p256::ecdsa::signature::hazmat::PrehashVerifier;
            self.key.verify_prehash(&digest, &sig).map_err(|_| {
                "KMS's signature does not verify with the key's public key".to_string()
            })?;
        }
        Ok(sig.to_der())
    }
}

/// A [`CaSigner`] as the certificate builder takes a signer; the last
/// signing error kept to say why.
pub(crate) struct BuilderSigner<'a> {
    pub(crate) signer: &'a dyn CaSigner,
    pub(crate) error: RefCell<Option<String>>,
}

impl<'a> BuilderSigner<'a> {
    pub(crate) fn new(signer: &'a dyn CaSigner) -> Self {
        Self {
            signer,
            error: RefCell::new(None),
        }
    }
}

impl Keypair for BuilderSigner<'_> {
    type VerifyingKey = VerifyingKey;
    fn verifying_key(&self) -> VerifyingKey {
        *self.signer.public_key()
    }
}

impl DynSignatureAlgorithmIdentifier for BuilderSigner<'_> {
    fn signature_algorithm_identifier(&self) -> x509_cert::spki::Result<AlgorithmIdentifierOwned> {
        Ok(ecdsa_with_sha256())
    }
}

impl Signer<DerSignature> for BuilderSigner<'_> {
    fn try_sign(&self, msg: &[u8]) -> Result<DerSignature, p256::ecdsa::signature::Error> {
        self.signer.sign(msg).map_err(|e| {
            *self.error.borrow_mut() = Some(e);
            p256::ecdsa::signature::Error::new()
        })
    }
}

/// `ecdsa-with-SHA256`, no parameters (RFC 5758).
pub fn ecdsa_with_sha256() -> AlgorithmIdentifierOwned {
    AlgorithmIdentifierOwned {
        oid: x509_cert::der::oid::db::rfc5912::ECDSA_WITH_SHA_256,
        parameters: None,
    }
}

/// The installations' CA: its certificate and what signs for it.
pub struct Ca {
    pub certificate: Certificate,
    pub signer: Box<dyn CaSigner>,
}

/// The key is never printed.
impl std::fmt::Debug for Ca {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ca")
            .field(
                "subject",
                &self.certificate.tbs_certificate.subject.to_string(),
            )
            .finish_non_exhaustive()
    }
}

impl Ca {
    /// Read the CA's certificate and key (PEM, SEC1 or PKCS #8), and check
    /// that the key is the certificate's.
    pub fn load(certificate: &Path, key: &Path) -> Result<Self, String> {
        let pem = read(certificate)?;
        let certificate = Certificate::from_pem(pem.as_bytes())
            .map_err(|e| format!("{} is not a PEM certificate: {e}", path(certificate)))?;
        let key = signing_key_from_pem(&read(key)?).map_err(|e| format!("{}: {e}", path(key)))?;
        Self::with(certificate, Box::new(LocalKey(key)))
    }

    /// The CA certificate in `certificate` signed for by `signer` (a KMS
    /// key): refused when they are not the same key.
    pub fn with_signer(certificate: &Path, signer: Box<dyn CaSigner>) -> Result<Self, String> {
        let pem = read(certificate)?;
        let certificate = Certificate::from_pem(pem.as_bytes())
            .map_err(|e| format!("{} is not a PEM certificate: {e}", path(certificate)))?;
        Self::with(certificate, signer)
    }

    /// From a PEM text (the service's configuration).
    pub fn from_pem(pem: &str, signer: Box<dyn CaSigner>) -> Result<Self, String> {
        let certificate = Certificate::from_pem(pem.trim().as_bytes())
            .map_err(|e| format!("the CA certificate is not PEM: {e}"))?;
        Self::with(certificate, signer)
    }

    fn with(certificate: Certificate, signer: Box<dyn CaSigner>) -> Result<Self, String> {
        let ca = Self {
            certificate,
            signer,
        };
        if ca.public_key()? != ca.certificate.tbs_certificate.subject_public_key_info {
            return Err("the CA key is not the CA certificate's key".into());
        }
        Ok(ca)
    }

    /// The CA's subject, exactly as its certificate encodes it: what every
    /// certificate and CRL it signs names as issuer.
    pub fn subject(&self) -> &Name {
        &self.certificate.tbs_certificate.subject
    }

    /// The CA's CN: what Roles Anywhere passes as the principal tag
    /// `x509Issuer/CN` of the sessions of the certificates it signs.
    pub fn common_name(&self) -> Result<String, String> {
        common_name_of_pem_certificate(&self.certificate)
    }

    pub fn public_key(&self) -> Result<SubjectPublicKeyInfoOwned, String> {
        public_key_info(self.signer.public_key())
    }
}

fn common_name_of_pem_certificate(certificate: &Certificate) -> Result<String, String> {
    let (_, cn) = subject_values(&certificate.tbs_certificate.subject);
    match cn.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err("the CA certificate's subject must have one CN".into()),
    }
}

/// The CN of a PEM certificate (the enrolment CA's, from Terraform).
pub fn common_name_of_pem(pem: &str) -> Result<String, String> {
    let certificate = Certificate::from_pem(pem.trim().as_bytes())
        .map_err(|e| format!("the CA certificate is not PEM: {e}"))?;
    common_name_of_pem_certificate(&certificate)
}

pub fn public_key_info(key: &VerifyingKey) -> Result<SubjectPublicKeyInfoOwned, String> {
    SubjectPublicKeyInfoOwned::from_key(*key).map_err(|e| e.to_string())
}

/// A new key from the operating system's randomness.
pub fn new_key() -> SigningKey {
    SigningKey::random(&mut OsRng)
}

/// A random positive serial of 16 bytes.
pub fn new_serial() -> Result<SerialNumber, String> {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    // Never zero at the front, so the serial keeps its 16 bytes.
    bytes[0] = (bytes[0] & 0x7f) | 0x40;
    SerialNumber::new(&bytes).map_err(|e| e.to_string())
}

/// A serial as people and `openssl x509 -serial` write it: hex, upper case.
pub fn serial_hex(serial: &SerialNumber) -> String {
    serial
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}

/// The OU and CN values of a subject, in order. Values that are not text
/// are left out.
pub fn subject_values(name: &Name) -> (Vec<String>, Vec<String>) {
    let (mut ou, mut cn) = (Vec::new(), Vec::new());
    for atv in name.0.iter().flat_map(|rdn| rdn.0.iter()) {
        let text = matches!(
            atv.value.tag(),
            Tag::Utf8String | Tag::PrintableString | Tag::Ia5String
        );
        let Some(value) = text
            .then(|| std::str::from_utf8(atv.value.value()).ok())
            .flatten()
        else {
            continue;
        };
        if atv.oid == rfc4519::OU {
            ou.push(value.to_string());
        } else if atv.oid == rfc4519::CN {
            cn.push(value.to_string());
        }
    }
    (ou, cn)
}

pub fn read(file: &Path) -> Result<String, String> {
    std::fs::read_to_string(file).map_err(|e| format!("could not read {}: {e}", path(file)))
}

pub fn path(file: &Path) -> String {
    file.display().to_string()
}
