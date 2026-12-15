//! The enrolment certificate renewed by the agent itself (decision 0035):
//! at two thirds of its life the agent makes a new key, asks the enrolment
//! service (`POST /v1/renew`) for a certificate of the same installation,
//! proving who it is with its current certificate and a signature of its
//! current key, and puts both in place once the new certificate checks.
//! Until then the current pair keeps working; a failure is tried again an
//! hour later. The service's address is `enrolment/service-url`, written when
//! `qd enrol --enrol-url` (install.sh's token path) got the certificate;
//! without it (an offline enrolment) nothing is renewed here and `qd doctor`
//! says so.
//!
//! The new key waits as `private-key.pem.next` (0600) until it is in place,
//! so a retry asks with the same key (the service answers the certificate
//! it already issued for it). The pair replaced is kept as `*.prev`.

use std::path::{Path, PathBuf};

use base64::Engine;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{DerSignature, SigningKey};
use p256::pkcs8::{EncodePrivateKey, LineEnding};
use serde_json::json;
use sha2::{Digest, Sha256};
use x509_cert::der::{DecodePem, Encode};
use x509_cert::Certificate;

use crate::paths::Paths;

/// After a failure, the next try waits this long.
pub const RETRY_SECS: i64 = 3600;

/// What the service's signature covers: the purpose, the installation, the
/// time (Unix seconds, within five minutes of the service's) and the new
/// request's SHA-256, so a captured proof serves for nothing else.
pub fn proof_message(installation: &str, time: i64, csr_pem: &str) -> String {
    format!(
        "government-data enrolment renewal\n{installation}\n{time}\n{}",
        hex::encode(Sha256::digest(csr_pem.trim().as_bytes()))
    )
}

/// The service's address, as install.sh kept it.
pub fn service_url_file(paths: &Paths) -> PathBuf {
    paths.private_key().with_file_name("service-url")
}

fn next_key_file(paths: &Paths) -> PathBuf {
    paths.private_key().with_extension("pem.next")
}

/// A certificate's bounds and installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub installation: String,
    pub not_before: i64,
    pub not_after: i64,
}

impl Held {
    /// Two thirds through its life.
    pub fn due_at(&self) -> i64 {
        self.not_before + (self.not_after - self.not_before) * 2 / 3
    }
}

fn unix(t: &x509_cert::time::Time) -> i64 {
    i64::try_from(t.to_unix_duration().as_secs()).unwrap_or(i64::MAX)
}

/// The certificate in `pem`: its installation (CN) and validity.
pub fn held(pem: &str) -> Result<Held, String> {
    let cert = Certificate::from_pem(pem.as_bytes())
        .map_err(|e| format!("the enrolment certificate is not PEM: {e}"))?;
    let installation = cn(&cert)?;
    let v = &cert.tbs_certificate.validity;
    Ok(Held {
        installation,
        not_before: unix(&v.not_before),
        not_after: unix(&v.not_after),
    })
}

fn cn(cert: &Certificate) -> Result<String, String> {
    use x509_cert::der::oid::db::rfc4519;
    cert.tbs_certificate
        .subject
        .0
        .iter()
        .flat_map(|rdn| rdn.0.iter())
        .find(|a| a.oid == rfc4519::CN)
        .and_then(|a| std::str::from_utf8(a.value.value()).ok())
        .map(str::to_string)
        .ok_or_else(|| "the enrolment certificate names no installation (CN)".into())
}

/// What a round did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Renewed {
    /// Not yet: due at this time.
    NotDue(i64),
    /// No service to ask (an offline enrolment).
    NoService,
    /// The new certificate is in place, until this time.
    Done { serial: String, not_after: i64 },
}

/// Renew when due (or now with `force`): ask, check, put in place.
pub fn renew_if_due(paths: &Paths, now: i64, force: bool) -> Result<Renewed, String> {
    let read = |f: &Path| {
        std::fs::read_to_string(f).map_err(|e| format!("could not read {}: {e}", f.display()))
    };
    let current_pem = read(&paths.certificate())?;
    let held = held(&current_pem)?;
    if !force && now < held.due_at() {
        return Ok(Renewed::NotDue(held.due_at()));
    }
    let url_file = service_url_file(paths);
    if !url_file.exists() {
        return Ok(Renewed::NoService);
    }
    let url = read(&url_file)?.trim().to_string();
    let current_key = crate::enrol::signing_key_from_pem(&read(&paths.private_key())?)?;
    let next_file = next_key_file(paths);
    let next_key = if next_file.exists() {
        crate::enrol::signing_key_from_pem(&read(&next_file)?)?
    } else {
        let key = SigningKey::random(&mut rand_core::OsRng);
        let pem = key
            .to_pkcs8_pem(LineEnding::LF)
            .map_err(|e| e.to_string())?;
        crate::enrol::write_private(&next_file, pem.as_bytes())?;
        key
    };
    let csr = crate::enrol::request_pem(&held.installation, &next_key)?;
    let message = proof_message(&held.installation, now, &csr);
    let signature: DerSignature = current_key.sign(message.as_bytes());
    let answer = crate::enrol_service::post(
        &url,
        "/v1/renew",
        &json!({
            "certificate": current_pem,
            "csr": csr,
            "time": now,
            "signature": base64::engine::general_purpose::STANDARD.encode(signature.to_bytes()),
        }),
    )
    .map_err(|e| e.to_string())?;
    let pem = answer["certificate"]
        .as_str()
        .ok_or("the service's answer has no certificate")?;
    let new = check_new(pem, &next_key, &held)?;
    put_in_place(paths, &current_pem, pem)?;
    Ok(Renewed::Done {
        serial: answer["serial"].as_str().unwrap_or_default().to_string(),
        not_after: new.not_after,
    })
}

/// The new certificate is for the new key, the same installation, and
/// lasts at least as long as the current one.
fn check_new(pem: &str, key: &SigningKey, current: &Held) -> Result<Held, String> {
    let cert = Certificate::from_pem(pem.as_bytes())
        .map_err(|e| format!("the service's certificate is not PEM: {e}"))?;
    let ours = x509_cert::spki::SubjectPublicKeyInfoOwned::from_key(*key.verifying_key())
        .and_then(|k| k.to_der().map_err(Into::into))
        .map_err(|e| e.to_string())?;
    let theirs = cert
        .tbs_certificate
        .subject_public_key_info
        .to_der()
        .map_err(|e| e.to_string())?;
    if ours != theirs {
        return Err("the service's certificate is not for the new key".into());
    }
    if cert.tbs_certificate.subject != crate::enrol::installation_subject(&current.installation)? {
        return Err(format!(
            "the service's certificate does not name installation {}",
            current.installation
        ));
    }
    let new = held(pem)?;
    if new.not_after < current.not_after {
        return Err("the service's certificate ends before the current one".into());
    }
    Ok(new)
}

/// The pair replaced kept as `.prev`; the new key, then the new
/// certificate, renamed into place (each rename whole).
fn put_in_place(paths: &Paths, current_pem: &str, new_pem: &str) -> Result<(), String> {
    let key = paths.private_key();
    let cert = paths.certificate();
    let io = |what: &str, e: std::io::Error| format!("{what}: {e}");
    let prev_key = key.with_extension("pem.prev");
    let _ = std::fs::remove_file(&prev_key);
    std::fs::copy(&key, &prev_key).map_err(|e| io("keeping the previous key", e))?;
    crate::enrol::write_replacing(&cert.with_extension("pem.prev"), current_pem.as_bytes())?;
    let staged = cert.with_extension("pem.next");
    crate::enrol::write_replacing(&staged, new_pem.as_bytes())?;
    std::fs::rename(next_key_file(paths), &key).map_err(|e| io("putting the new key", e))?;
    std::fs::rename(&staged, &cert).map_err(|e| io("putting the new certificate", e))
}

/// The file `qd renew --enrolment` writes to ask the running service to
/// renew the enrolment certificate at its next round.
pub fn request_file(paths: &Paths) -> PathBuf {
    paths.data_dir().join("updater/renew-enrolment-requested")
}

/// The service's round: try when due or asked ([`request_file`]), again an
/// hour after a failure (`last_failed`, Unix seconds, kept by the caller);
/// say what happened.
pub fn round(paths: &Paths, now: i64, last_failed: &mut Option<i64>) {
    let asked = request_file(paths).exists();
    if !paths.certificate().exists()
        || (!asked && last_failed.is_some_and(|t| now - t < RETRY_SECS))
    {
        return;
    }
    let outcome = renew_if_due(paths, now, asked);
    if asked && outcome.is_ok() {
        let _ = std::fs::remove_file(request_file(paths));
    }
    match outcome {
        Ok(Renewed::NotDue(_)) => {}
        Ok(Renewed::NoService) => {
            tracing::debug!("the enrolment certificate is due but no enrolment service is known");
        }
        Ok(Renewed::Done { serial, not_after }) => {
            *last_failed = None;
            tracing::info!(%serial, not_after, "the enrolment certificate was renewed");
        }
        Err(err) => {
            *last_failed = Some(now);
            tracing::warn!(
                "the enrolment certificate could not be renewed, again in an hour (the current \
                 one keeps working): {err}"
            );
        }
    }
}

/// `qd renew --enrolment`: renew now under the agent's lock, or ask the
/// running service to at its next round.
pub fn command(paths: &Paths) -> std::process::ExitCode {
    use std::process::ExitCode;
    let done = match crate::service::lock(paths) {
        Ok(_lock) => renew_if_due(paths, chrono::Utc::now().timestamp(), true),
        Err(e) if e.contains("another agent runs") => {
            let file = request_file(paths);
            return match std::fs::write(&file, format!("{}\n", chrono::Utc::now().to_rfc3339())) {
                Ok(()) => {
                    println!("enrolment  asked: the running service renews it at its next round (its log says when)");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {}: {e}", file.display());
                    ExitCode::FAILURE
                }
            };
        }
        Err(e) => Err(e),
    };
    match done {
        Ok(Renewed::Done { serial, not_after }) => {
            let until = chrono::DateTime::from_timestamp(not_after, 0).unwrap_or_default();
            println!("enrolment  renewed: serial {serial}, until {until}");
            ExitCode::SUCCESS
        }
        Ok(Renewed::NoService) => {
            eprintln!("error: no enrolment service is known here (an offline enrolment): the publisher signs a new request (qsdk sign-enrolment)");
            ExitCode::FAILURE
        }
        Ok(Renewed::NotDue(_)) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[path = "enrol_renew_tests.rs"]
mod tests;
