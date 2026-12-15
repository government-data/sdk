//! The backup key and the envelope every object of an off-host copy is
//! sealed in (decision 0034): AES-256-GCM with a key only the server and
//! the administrator hold, so the target's operator reads nothing.
//!
//! An object is `QDB1 | key id (8) | nonce (12) | ciphertext and tag`. The
//! key id (the first 8 bytes of SHA-256 over a label and the key) says
//! which key sealed it, so a wrong key is named before anything is
//! decrypted. The associated data is the header and the object's own name
//! (`<backup>/<object>`): an object moved to another name or another
//! backup does not open. A nonce is random per object (12 bytes; a key
//! seals far fewer than 2^32 objects).

use std::path::Path;

use base64::Engine;
use rand_core::RngCore;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use sha2::{Digest, Sha256};

/// The envelope's first bytes.
pub const MAGIC: &[u8; 4] = b"QDB1";
/// How the key is written: `qdbk1:<base64url of 32 bytes>`.
pub const KEY_PREFIX: &str = "qdbk1:";
const ID_LEN: usize = 8;
const HEADER: usize = MAGIC.len() + ID_LEN + NONCE_LEN;

/// The backup key: 32 bytes. Never printed but by `qd backup key show`.
#[derive(Clone, PartialEq, Eq)]
pub struct BackupKey([u8; 32]);

impl std::fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BackupKey({})", self.id())
    }
}

/// Why an object did not open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// Not an envelope of this format.
    NotSealed,
    /// Sealed with another key (its id).
    OtherKey(String),
    /// The right key, but the bytes or the name were changed.
    Altered,
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSealed => write!(f, "not an object of an off-host backup"),
            Self::OtherKey(id) => write!(
                f,
                "sealed with the backup key {id}, not this server's: import that key \
                 (qd backup key import)"
            ),
            Self::Altered => write!(f, "does not open: it was altered or moved"),
        }
    }
}

impl BackupKey {
    /// A new random key.
    pub fn generate() -> Self {
        let mut k = [0u8; 32];
        rand_core::OsRng.fill_bytes(&mut k);
        Self(k)
    }

    /// From its text form (`qdbk1:…`), surrounding blanks ignored.
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = || "not a backup key (qdbk1: and 43 characters)".to_string();
        let b64 = text.trim().strip_prefix(KEY_PREFIX).ok_or_else(bad)?;
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(b64)
            .map_err(|_| bad())?;
        let k: [u8; 32] = bytes.try_into().map_err(|_| bad())?;
        Ok(Self(k))
    }

    /// Its text form, for the administrator to keep off the server.
    pub fn text(&self) -> String {
        format!(
            "{KEY_PREFIX}{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(self.0)
        )
    }

    fn id_bytes(&self) -> [u8; ID_LEN] {
        let d = Sha256::new()
            .chain_update(b"government-data backup key id\0")
            .chain_update(self.0)
            .finalize();
        let mut id = [0u8; ID_LEN];
        id.copy_from_slice(&d[..ID_LEN]);
        id
    }

    /// Its id, 16 hex characters: says which key, reveals nothing of it.
    pub fn id(&self) -> String {
        hex::encode(self.id_bytes())
    }

    /// The key at `file` (`0600`).
    pub fn load(file: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", file.display()))
    }

    fn aead(&self) -> LessSafeKey {
        // 32 bytes is AES-256's length: this cannot fail.
        LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &self.0).expect("a 32-byte key"))
    }

    /// `plain` sealed under the object's `name`.
    pub fn seal(&self, name: &str, plain: &[u8]) -> Vec<u8> {
        let mut nonce = [0u8; NONCE_LEN];
        rand_core::OsRng.fill_bytes(&mut nonce);
        let mut out = Vec::with_capacity(HEADER + plain.len() + AES_256_GCM.tag_len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.id_bytes());
        out.extend_from_slice(&nonce);
        let mut aad = out.clone();
        aad.extend_from_slice(name.as_bytes());
        let mut body = plain.to_vec();
        self.aead()
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(&aad),
                &mut body,
            )
            .expect("AES-GCM seals any length below 64 GB");
        out.extend_from_slice(&body);
        out
    }

    /// The key id an object was sealed with, read from its header.
    pub fn sealed_with(sealed: &[u8]) -> Result<String, OpenError> {
        if sealed.len() < HEADER || &sealed[..MAGIC.len()] != MAGIC {
            return Err(OpenError::NotSealed);
        }
        Ok(hex::encode(&sealed[MAGIC.len()..MAGIC.len() + ID_LEN]))
    }

    /// The object's bytes, if this key sealed it under `name` unchanged.
    pub fn open(&self, name: &str, sealed: &[u8]) -> Result<Vec<u8>, OpenError> {
        let id = Self::sealed_with(sealed)?;
        if id != self.id() {
            return Err(OpenError::OtherKey(id));
        }
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&sealed[MAGIC.len() + ID_LEN..HEADER]);
        let mut aad = sealed[..HEADER].to_vec();
        aad.extend_from_slice(name.as_bytes());
        let mut body = sealed[HEADER..].to_vec();
        let plain = self
            .aead()
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(&aad),
                &mut body,
            )
            .map_err(|_| OpenError::Altered)?;
        Ok(plain.to_vec())
    }
}
