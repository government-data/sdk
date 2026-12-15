//! The recovery kit (decision 0034, point 2): one file with what a new
//! master needs to reach its backups and read them when this one is lost.
//!
//! - the backup key (`qdbk1:…`);
//! - the lake's target: the bucket, the lake machine's name, port and
//!   address, the bucket user's keys (the user is limited to that bucket);
//! - the installation's CA (its SHA-256 beside it: the lake's certificate
//!   is checked against it) and the agent's certificate and key, which
//!   the lake's gate requires (a client certificate of that CA);
//! - the target the entity named outside the installation, if any;
//! - who it is of: the installation, its machine name, domain and
//!   address, the platform version and the enrolment's serial (the old
//!   server's, to revoke once a new one is enrolled).
//!
//! It reads every backup: kept off the servers, as a password is. `qd
//! backup kit --out FILE` writes it (`0600`), never to a log; `qd backup
//! kit import FILE` (or `install.sh --restore-from FILE`) takes it on a
//! new server. `qd doctor` warns until a kit was written, and again when
//! the one written no longer reaches the backups (the key, the lake's
//! target or its keys changed) or its certificate ends within 30 days.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::crypt::BackupKey;
use super::{config_dir, key_file, write_secret, State, Target, Which};
use crate::paths::Paths;

/// The kit's format.
pub const FORMAT: u32 = 1;

/// The kit's copy of the TLS files on a new server.
pub fn tls_dir(paths: &Paths) -> PathBuf {
    config_dir(paths).join("kit-tls")
}

/// What `qd doctor` remembers of the last kit written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exported {
    pub at: DateTime<Utc>,
    /// What it reaches: [`fingerprint`] of the key and the targets.
    pub fingerprint: String,
    /// When its certificate ends.
    pub certificate_until: Option<DateTime<Utc>>,
    /// Its certificate's serial (lowercase hex): a kit whose certificate is
    /// no longer this server's (signed again, the old one revoked by a
    /// restore) must be written again.
    #[serde(default)]
    pub certificate_serial: Option<String>,
}

/// A PEM certificate's serial, lowercase hex of whole bytes without a
/// leading zero byte (as the core keeps them).
pub fn certificate_serial(pem: &str) -> Option<String> {
    use x509_cert::der::DecodePem;
    let c = x509_cert::Certificate::from_pem(pem.as_bytes()).ok()?;
    let bytes = c.tbs_certificate.serial_number.as_bytes();
    let start = bytes
        .iter()
        .position(|b| *b != 0)
        .unwrap_or(bytes.len().saturating_sub(1));
    Some(hex::encode(&bytes[start..]))
}

/// The agent's own certificate's serial now.
pub fn agent_serial(paths: &Paths) -> Option<String> {
    std::fs::read_to_string(paths.internal_certificate())
        .ok()
        .and_then(|pem| certificate_serial(&pem))
}

/// The kit, as written.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kit {
    pub format: u32,
    pub installation: String,
    pub machine_name: String,
    pub domain: String,
    #[serde(default)]
    pub address: String,
    pub platform: String,
    #[serde(default)]
    pub enrolment_serial: String,
    pub exported: DateTime<Utc>,
    pub backup_key: String,
    /// SHA-256 of the CA's DER, hex.
    pub ca_sha256: String,
    pub ca: String,
    pub certificate: String,
    pub private_key: String,
    #[serde(default)]
    pub lake: Option<Target>,
    #[serde(default)]
    pub remote: Option<Target>,
}

/// Its keys are never printed.
impl std::fmt::Debug for Kit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kit")
            .field("installation", &self.installation)
            .field("machine_name", &self.machine_name)
            .field("platform", &self.platform)
            .finish_non_exhaustive()
    }
}

/// SHA-256 of the first certificate of `pem`'s DER, hex.
pub fn ca_sha256(pem: &str) -> Result<String, String> {
    use x509_cert::der::{DecodePem, Encode};
    let c = x509_cert::Certificate::from_pem(pem.as_bytes()).map_err(|e| format!("the CA: {e}"))?;
    let der = c.to_der().map_err(|e| format!("the CA: {e}"))?;
    Ok(hex::encode(Sha256::digest(der)))
}

/// What a kit reaches: the key and each target's bucket, place and keys
/// (not its retention, nor where its TLS files are).
pub fn fingerprint(key: &BackupKey, lake: Option<&Target>, remote: Option<&Target>) -> String {
    let mut h = Sha256::new();
    h.update(key.text().as_bytes());
    for t in [lake, remote].into_iter().flatten() {
        for part in [
            t.bucket.as_str(),
            t.prefix.as_str(),
            t.endpoint.as_deref().unwrap_or(""),
            t.connect.as_deref().unwrap_or(""),
            t.access_key_id.as_str(),
            t.secret_access_key.as_str(),
        ] {
            h.update(part.as_bytes());
            h.update([0]);
        }
    }
    hex::encode(&h.finalize()[..16])
}

/// What the kit written now reaches.
pub fn current_fingerprint(paths: &Paths) -> Result<String, String> {
    let key = BackupKey::load(&key_file(paths))?;
    let lake = Which::Lake.load(paths)?;
    let remote = Which::Remote.load(paths)?;
    Ok(fingerprint(&key, lake.as_ref(), remote.as_ref()))
}

/// `key` of the core's `.env`.
fn core_env(paths: &Paths, key: &str) -> String {
    let text = std::fs::read_to_string(paths.install_dir().join("core/.env")).unwrap_or_default();
    let prefix = format!("{key}=");
    text.lines()
        .filter_map(|l| l.trim().strip_prefix(prefix.as_str()))
        .map(|v| v.trim().trim_matches('"').to_string())
        .rfind(|v| !v.is_empty())
        .unwrap_or_default()
}

/// The enrolment certificate's serial, hex upper case; empty when it does
/// not read.
fn enrolment_serial(paths: &Paths) -> String {
    use x509_cert::der::DecodePem;
    std::fs::read_to_string(paths.certificate())
        .ok()
        .and_then(|pem| x509_cert::Certificate::from_pem(pem.as_bytes()).ok())
        .map(|c| hex::encode_upper(c.tbs_certificate.serial_number.as_bytes()))
        .unwrap_or_default()
}

/// `agent.toml`'s installation, read alone (the rest may be missing yet).
fn installation_id(paths: &Paths) -> Option<String> {
    std::fs::read_to_string(paths.config_file())
        .ok()
        .and_then(|t| toml::from_str::<toml::Value>(&t).ok())
        .and_then(|v| v.get("installation")?.as_str().map(str::to_string))
        .filter(|i| !i.is_empty())
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The kit of this server, as it is now.
pub fn make(paths: &Paths) -> Result<Kit, String> {
    let key = BackupKey::load(&key_file(paths))?;
    let lake = Which::Lake.load(paths)?;
    let remote = Which::Remote.load(paths)?;
    if lake.is_none() && remote.is_none() {
        return Err(
            "no target yet: the lake's is made once a lake machine is approved (qd backup \
             status); or qd backup remote set"
                .into(),
        );
    }
    let ca = read(&paths.internal_ca())?;
    let about = super::about(paths)?;
    let strip = |t: Option<Target>| {
        t.map(|mut t| {
            t.tls_dir = None;
            t
        })
    };
    Ok(Kit {
        format: FORMAT,
        installation: installation_id(paths).unwrap_or(about.installation),
        machine_name: core_env(paths, "INTERNAL_DOMAIN"),
        domain: core_env(paths, "APP_DOMAIN"),
        address: core_env(paths, "QD_CORE_ADDRESS"),
        platform: about.platform,
        enrolment_serial: enrolment_serial(paths),
        exported: Utc::now(),
        backup_key: key.text(),
        ca_sha256: ca_sha256(&ca)?,
        ca,
        certificate: read(&paths.internal_certificate())?,
        private_key: read(&paths.internal_private_key())?,
        lake: strip(lake),
        remote: strip(remote),
    })
}

impl Kit {
    pub fn to_text(&self) -> Result<String, String> {
        let body = toml::to_string(self).map_err(|e| format!("the kit: {e}"))?;
        Ok(format!(
            "# Government Data's recovery kit of {} (decision 0034), {}.\n\
             # It reads every backup of this installation: keep it off its servers,\n\
             # as a password is (a password manager, a safe). On a new server:\n\
             # install.sh --restore-from THIS-FILE (guide: Backups and recovery).\n{body}",
            self.installation,
            self.exported.format("%Y-%m-%d %H:%M UTC")
        ))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let k: Self = toml::from_str(text).map_err(|e| format!("not a recovery kit: {e}"))?;
        if k.format != FORMAT {
            return Err(format!(
                "a kit of format {}: this agent reads {FORMAT}",
                k.format
            ));
        }
        BackupKey::parse(&k.backup_key)?;
        if ca_sha256(&k.ca)? != k.ca_sha256 {
            return Err("the kit's CA is not the one its SHA-256 names: it was altered".into());
        }
        for t in [&k.lake, &k.remote].into_iter().flatten() {
            t.check()?;
        }
        if k.lake.is_none() && k.remote.is_none() {
            return Err("the kit names no target".into());
        }
        Ok(k)
    }
}

/// `qd backup kit --out FILE`: written `0600` (`-`: standard output), and
/// remembered for `qd doctor`.
pub fn export(paths: &Paths, out: &str) -> Result<Vec<String>, String> {
    let kit = make(paths)?;
    let text = kit.to_text()?;
    if out == "-" {
        use std::io::Write;
        std::io::stdout()
            .write_all(text.as_bytes())
            .map_err(|e| format!("standard output: {e}"))?;
    } else {
        let file = Path::new(out);
        if file.exists() {
            return Err(format!(
                "{out} exists: give another file (the kit is never written over)"
            ));
        }
        write_secret(file, text.as_bytes())?;
    }
    let key = BackupKey::parse(&kit.backup_key)?;
    let until = crate::api::internal_files::not_after(kit.certificate.as_bytes()).ok();
    let mut state = State::load(paths);
    state.kit = Some(Exported {
        at: kit.exported,
        fingerprint: current_fingerprint(paths)?,
        certificate_until: until,
        certificate_serial: certificate_serial(&kit.certificate),
    });
    state.key_shown = Some(kit.exported);
    state.save(paths)?;
    let mut lines = Vec::new();
    if out != "-" {
        lines.push(format!("recovery kit written to {out} (0600)"));
    }
    lines.push(format!(
        "it holds the backup key {}, {} and the agent's certificate{}: move it off this \
         server now and keep it as a password",
        key.id(),
        [
            kit.lake
                .as_ref()
                .map(|t| format!("the lake's target {}", t.describe())),
            kit.remote
                .as_ref()
                .map(|t| format!("the target {}", t.describe())),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" and "),
        until.map_or_else(String::new, |u| format!(
            " (until {})",
            u.format("%Y-%m-%d")
        )),
    ));
    Ok(lines)
}

/// `qd backup kit import FILE [--replace]`: the key, the targets and the
/// TLS files put on this server (a new one, before or after its install).
pub fn import(paths: &Paths, file: &str, replace: bool) -> Result<Vec<String>, String> {
    let kit = Kit::parse(&read(Path::new(file))?)?;
    if let Some(installation) = installation_id(paths) {
        if !installation.is_empty() && installation != kit.installation {
            return Err(format!(
                "the kit is of {}, this server is {}: a kit restores only its own \
                 installation",
                kit.installation, installation
            ));
        }
    }
    let new = BackupKey::parse(&kit.backup_key)?;
    let mut lines = Vec::new();
    let kf = key_file(paths);
    match BackupKey::load(&kf) {
        Ok(old) if old == new => {}
        Ok(old) if !replace => {
            return Err(format!(
                "this server holds the backup key {}: --replace to put the kit's {} in its \
                 place (the old one is kept beside it)",
                old.id(),
                new.id()
            ))
        }
        Ok(old) => {
            let kept = kf.with_file_name(format!("backup.key.{}", old.id()));
            write_secret(&kept, format!("{}\n", old.text()).as_bytes())?;
            write_secret(&kf, format!("{}\n", new.text()).as_bytes())?;
        }
        Err(_) => write_secret(&kf, format!("{}\n", new.text()).as_bytes())?,
    }
    lines.push(format!("the backup key {} is this server's", new.id()));
    let dir = tls_dir(paths);
    write_secret(&dir.join("ca.pem"), kit.ca.as_bytes())?;
    write_secret(&dir.join("certificate.pem"), kit.certificate.as_bytes())?;
    write_secret(&dir.join("private-key.pem"), kit.private_key.as_bytes())?;
    if let Some(mut t) = kit.lake.clone() {
        t.tls_dir = Some(dir.clone());
        write_secret(&Which::Lake.file(paths), t.to_toml().as_bytes())?;
        lines.push(format!(
            "the lake's target {} (connect {}), with the kit's certificate (CA {})",
            t.describe(),
            t.connect.as_deref().unwrap_or("-"),
            &kit.ca_sha256[..16]
        ));
    }
    if let Some(t) = &kit.remote {
        let f = Which::Remote.file(paths);
        if f.exists() && !replace {
            lines.push(format!(
                "{} kept (--replace to take the kit's)",
                f.display()
            ));
        } else {
            write_secret(&f, t.to_toml().as_bytes())?;
            lines.push(format!("the target {}", t.describe()));
        }
    }
    let mut state = State::load(paths);
    state.key_shown = Some(Utc::now());
    state.kit = Some(Exported {
        at: kit.exported,
        fingerprint: current_fingerprint(paths)?,
        certificate_until: crate::api::internal_files::not_after(kit.certificate.as_bytes()).ok(),
        certificate_serial: certificate_serial(&kit.certificate),
    });
    state.save(paths)?;
    write_secret(&imported_file(paths), kit_summary(&kit).as_bytes())?;
    lines.push(format!(
        "kit of {} ({} at {}, platform {}) imported",
        kit.installation, kit.machine_name, kit.domain, kit.platform
    ));
    Ok(lines)
}

/// Who the imported kit is of, without its secrets, for install.sh and
/// the restore's last step.
pub fn imported_file(paths: &Paths) -> PathBuf {
    paths.data_dir().join("offsite/kit.json")
}

fn kit_summary(k: &Kit) -> String {
    serde_json::json!({
        "installation": k.installation,
        "machine_name": k.machine_name,
        "domain": k.domain,
        "address": k.address,
        "platform": k.platform,
        "enrolment_serial": k.enrolment_serial,
        "certificate_serial": certificate_serial(&k.certificate),
        "exported": k.exported,
    })
    .to_string()
}

#[cfg(test)]
#[path = "kit_tests.rs"]
mod tests;
