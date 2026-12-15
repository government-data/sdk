//! The installation code (decision 0018): everything a new server needs
//! from the release side, and the web's domain, in one line the operator
//! pastes. `qsdk new-installation` makes it; `qd code show` reads it for
//! the installer. It is not a secret: it authorizes nothing without an
//! enrolment certificate signed by a person.
//!
//! `qdc1-` then the base64url (unpadded) of a compact JSON object. Pure:
//! no file, no clock, no random source; the caller gives them.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use p256::pkcs8::{DecodePublicKey, EncodePublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::{Aws, Config};

/// What every code starts with: `qdc` and its format.
pub const PREFIX: &str = "qdc1-";
/// The format this agent reads and writes.
pub const FORMAT: u32 = 1;
/// What every generated installation id starts with.
pub const ID_PREFIX: &str = "qd-";

/// Crockford's base32, lowercase: the ULID's alphabet.
const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
/// A ULID's length in characters.
const ULID_LEN: usize = 26;

/// One installation's code, its keys in the order they are written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallationCode {
    pub v: u32,
    pub installation: String,
    pub region: String,
    pub bucket: String,
    pub trust_anchor_arn: String,
    pub profile_arn: String,
    pub role_arn: String,
    pub channel: String,
    pub domain: String,
    pub index_key_sha256: String,
}

impl InstallationCode {
    /// The code's text, once its fields are checked.
    pub fn encode(&self) -> Result<String, String> {
        self.check()?;
        let json = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(json)))
    }

    /// Read a code; surrounding whitespace is ignored, none inside.
    pub fn decode(code: &str) -> Result<Self, String> {
        let code = code.trim();
        let Some(body) = code.strip_prefix(PREFIX) else {
            return Err(match code.split_once('-') {
                Some((p, _)) if p.starts_with("qdc") => {
                    format!(
                        "a code of format {:?}: this agent reads format {FORMAT}",
                        &p[3..]
                    )
                }
                _ => "not an installation code (it starts with qdc1-)".into(),
            });
        };
        let json = URL_SAFE_NO_PAD.decode(body).map_err(|_| {
            "the installation code is damaged (not base64url): paste it whole".to_string()
        })?;
        let code: Self = serde_json::from_slice(&json)
            .map_err(|e| format!("the installation code is damaged: {e}"))?;
        code.check()?;
        Ok(code)
    }

    /// Every field, as `agent.toml` and the installer check them.
    pub fn check(&self) -> Result<(), String> {
        if self.v != FORMAT {
            return Err(format!(
                "a code of format {}: this agent reads format {FORMAT}",
                self.v
            ));
        }
        if !matches!(self.channel.as_str(), "stable" | "patch") {
            return Err(format!("channel {:?}: stable or patch", self.channel));
        }
        check_domain(&self.domain)?;
        if !is_sha256(&self.index_key_sha256) {
            return Err("index_key_sha256 is not 64 lowercase hexadecimal digits".into());
        }
        self.config().check()
    }

    /// `key=value` lines for the installer, in the order of the fields.
    /// Every value is one [`Self::check`] admits: no space, quote, `=`, `$`
    /// or newline.
    pub fn shell_lines(&self) -> String {
        [
            ("installation", &self.installation),
            ("region", &self.region),
            ("bucket", &self.bucket),
            ("trust_anchor_arn", &self.trust_anchor_arn),
            ("profile_arn", &self.profile_arn),
            ("role_arn", &self.role_arn),
            ("channel", &self.channel),
            ("domain", &self.domain),
            ("index_key_sha256", &self.index_key_sha256),
        ]
        .iter()
        .map(|(k, v)| format!("{k}={v}\n"))
        .collect()
    }

    /// The settings these fields would give, to check them by `agent.toml`'s
    /// own rules.
    fn config(&self) -> Config {
        let channel = if self.channel == "patch" {
            index_model::Channel::Patch
        } else {
            index_model::Channel::Stable
        };
        Config {
            installation: self.installation.clone(),
            channel,
            helper_image: None,
            origin: Aws {
                region: self.region.clone(),
                bucket: self.bucket.clone(),
                trust_anchor_arn: self.trust_anchor_arn.clone(),
                profile_arn: self.profile_arn.clone(),
                role_arn: self.role_arn.clone(),
                signing_helper: crate::config::SIGNING_HELPER.into(),
            }
            .origin(),
            legacy_aws: true,
            api: None,
        }
    }
}

/// What `qd code show` prints: the code's [`InstallationCode::shell_lines`].
pub fn show(code: &str) -> Result<String, String> {
    InstallationCode::decode(code).map(|c| c.shell_lines())
}

/// A new installation's id: `qd-` and the lowercase ULID of `millis` since
/// the epoch (48 bits; higher bits are dropped) and `random` (80 bits).
pub fn new_id(millis: u64, random: [u8; 10]) -> String {
    let mut value = u128::from(millis & 0xFFFF_FFFF_FFFF) << 80;
    let mut tail = [0u8; 16];
    tail[6..].copy_from_slice(&random);
    value |= u128::from_be_bytes(tail);
    let mut out = [0u8; ULID_LEN];
    for (i, c) in out.iter_mut().rev().enumerate() {
        *c = ALPHABET[((value >> (5 * i)) & 31) as usize];
    }
    // ALPHABET is ASCII, so the bytes are a string.
    format!("{ID_PREFIX}{}", String::from_utf8_lossy(&out))
}

/// Whether `id` is one [`new_id`] makes: `qd-` and 26 lowercase Crockford
/// characters, the first `0` to `7`.
pub fn is_generated_id(id: &str) -> bool {
    let Some(ulid) = id.strip_prefix(ID_PREFIX) else {
        return false;
    };
    ulid.len() == ULID_LEN
        && ulid.bytes().all(|b| ALPHABET.contains(&b))
        && matches!(ulid.as_bytes()[0], b'0'..=b'7')
}

/// The SHA-256 (lowercase hex) of a PEM public key's DER
/// SubjectPublicKeyInfo: what `openssl pkey -pubin -outform DER | sha256sum`
/// prints. The index's key is P-256.
pub fn key_sha256(pem: &str) -> Result<String, String> {
    let key = p256::PublicKey::from_public_key_pem(pem.trim())
        .map_err(|e| format!("not a P-256 public key in PEM: {e}"))?;
    let der = key.to_public_key_der().map_err(|e| e.to_string())?;
    Ok(hex::encode(Sha256::digest(der.as_bytes())))
}

/// A lowercase DNS name: labels of letters, digits and `-` (not first or
/// last), 1 to 63 each, at most 253 in all.
pub fn check_domain(domain: &str) -> Result<(), String> {
    let label_ok = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    if domain.is_empty() || domain.len() > 253 || !domain.split('.').all(label_ok) {
        return Err(format!(
            "domain {domain:?} is not a lowercase DNS name (letters, digits, '-' and '.')"
        ));
    }
    Ok(())
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
#[path = "code_tests.rs"]
mod tests;
