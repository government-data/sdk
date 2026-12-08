//! Settings → Mail for a module that sends mail itself and asks for it in
//! its manifest (`settings: [mail]`, Grafana's alerts; core decision 0072, points 8 and 9, as
//! amended on 2026-12-08): Settings → Mail, read from the core
//! (`GET /updater/v1/mail`) before each round, written as `QD_MAIL_*`
//! lines in the module's `.env` and its password in
//! `secrets/mail-password`, so a person sets the mail once, in the core.
//!
//! | `.env` key              | Value                                         |
//! | ----------------------- | --------------------------------------------- |
//! | `QD_MAIL_ENABLED`       | `true`                                        |
//! | `QD_MAIL_HOST`          | `host:port`                                   |
//! | `QD_MAIL_SECURITY`      | `none`, `starttls` or `tls`                   |
//! | `QD_MAIL_USER`          | the SMTP user (empty: no authentication)      |
//! | `QD_MAIL_FROM_ADDRESS`  | the sender's address                          |
//! | `QD_MAIL_FROM_NAME`     | the sender's name                             |
//! | `QD_MAIL_ALERT_EMAILS`  | the alerts' mailboxes, separated by `;` (may be empty) |
//! | `QD_MAIL_PASSWORD_FILE` | the password's file                           |
//! | `QD_MAIL_REVISION`      | a digest of all of it, password included      |
//!
//! The revision goes into the services' environment, so Compose recreates
//! them when only the password changed. While the core gives no mail (off,
//! through Microsoft Graph) the lines and the file are
//! removed, and whatever a person wrote in the `.env` applies again. The
//! password is never logged. Values go between single quotes (no
//! interpolation); one with a quote or a line break is refused.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The prefix of the `.env` keys it writes.
pub const PREFIX: &str = "QD_MAIL_";

/// The password's file, in the module's `secrets/`.
pub const PASSWORD_FILE: &str = "mail-password";

/// `GET /updater/v1/mail`'s `mail`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct ModuleMail {
    pub host: String,
    pub port: u16,
    pub security: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    pub from_address: String,
    #[serde(default)]
    pub from_name: String,
    #[serde(default)]
    pub alert_emails: Vec<String>,
}

impl std::fmt::Debug for ModuleMail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModuleMail")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &self.username)
            .field("from_address", &self.from_address)
            .field("from_name", &self.from_name)
            .field("alert_emails", &self.alert_emails)
            .finish_non_exhaustive()
    }
}

/// The `.env` lines for `mail`, its password in `password_file`.
pub fn env_lines(mail: &ModuleMail, password_file: &Path) -> Result<Vec<(String, String)>, String> {
    if !["none", "starttls", "tls"].contains(&mail.security.as_str()) {
        return Err(format!(
            "the mail's security {:?} is not known",
            mail.security
        ));
    }
    let mut digest = Sha256::new();
    for part in [
        mail.host.as_str(),
        &mail.port.to_string(),
        &mail.security,
        &mail.username,
        &mail.password,
        &mail.from_address,
        &mail.from_name,
        &mail.alert_emails.join(";"),
    ] {
        digest.update(part.as_bytes());
        digest.update([0]);
    }
    let revision = hex::encode(digest.finalize())[..16].to_string();
    let lines = [
        ("ENABLED", "true".to_string()),
        ("HOST", format!("{}:{}", mail.host, mail.port)),
        ("SECURITY", mail.security.clone()),
        ("USER", mail.username.clone()),
        ("FROM_ADDRESS", mail.from_address.clone()),
        ("FROM_NAME", mail.from_name.clone()),
        ("ALERT_EMAILS", mail.alert_emails.join(";")),
        ("PASSWORD_FILE", password_file.display().to_string()),
        ("REVISION", revision),
    ];
    lines
        .into_iter()
        .map(|(k, v)| {
            if v.contains(['\'', '\n', '\r']) {
                Err(format!(
                    "{PREFIX}{k} has a quote or a line break: not written"
                ))
            } else {
                Ok((format!("{PREFIX}{k}"), v))
            }
        })
        .collect()
}

/// `env` with its `QD_MAIL_*` lines set to `lines` (none: removed), the
/// other lines as they are; whether it changed. Written whole, `0600`.
pub fn write_env(env: &Path, lines: &[(String, String)]) -> Result<bool, String> {
    write_env_keys(env, PREFIX, lines)
}

/// `env` with its lines whose key starts with `prefix` set to `lines`
/// (none: removed), the other lines as they are; whether it changed.
/// Written whole, `0600`.
pub fn write_env_keys(
    env: &Path,
    prefix: &str,
    lines: &[(String, String)],
) -> Result<bool, String> {
    let old = match std::fs::read_to_string(env) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: read: {e}", env.display())),
    };
    // Already those lines, wherever they stand: unchanged (another writer
    // of the same .env appends its own after them, and neither may move
    // the other's every round).
    let present: Vec<&str> = old
        .lines()
        .filter(|l| l.trim_start().starts_with(prefix))
        .collect();
    let wanted: Vec<String> = lines.iter().map(|(k, v)| format!("{k}='{v}'")).collect();
    if present.len() == wanted.len() && present.iter().zip(&wanted).all(|(a, b)| a.trim() == b) {
        return Ok(false);
    }
    let mut kept: Vec<&str> = old
        .lines()
        .filter(|l| !l.trim_start().starts_with(prefix))
        .collect();
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    let mut text = kept.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    for (k, v) in lines {
        text.push_str(&format!("{k}='{v}'\n"));
    }
    if text == old {
        return Ok(false);
    }
    let tmp = env.with_file_name(".env.mail");
    write_new(&tmp, text.as_bytes(), 0o600)?;
    std::fs::rename(&tmp, env).map_err(|e| format!("{}: rename into place: {e}", env.display()))?;
    Ok(true)
}

/// `secrets/mail-password` in `dir` holding `password`, given to `uid`,
/// mode `0400` (none: removed); whether it changed.
pub fn write_password(dir: &Path, password: Option<&str>, uid: u32) -> Result<bool, String> {
    let file = dir.join(PASSWORD_FILE);
    let Some(password) = password else {
        return match std::fs::remove_file(&file) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("{}: remove: {e}", file.display())),
        };
    };
    if std::fs::read(&file).is_ok_and(|b| b == password.as_bytes()) {
        return Ok(false);
    }
    if !dir.exists() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: make: {e}", dir.display()))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: set its mode: {e}", dir.display()))?;
    }
    let tmp = dir.join(format!(".{PASSWORD_FILE}.tmp"));
    write_new(&tmp, password.as_bytes(), 0o600)?;
    std::os::unix::fs::chown(&tmp, Some(uid), None)
        .map_err(|e| format!("{}: give it to uid {uid}: {e}", tmp.display()))?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o400))
        .map_err(|e| format!("{}: set its mode: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &file)
        .map_err(|e| format!("{}: rename into place: {e}", file.display()))?;
    Ok(true)
}

/// A new file at `path` (one left aside is replaced) with `bytes`.
fn write_new(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let _ = std::fs::remove_file(path);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .map_err(|e| format!("{}: create: {e}", path.display()))?;
    f.write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("{}: write: {e}", path.display()))
}

#[cfg(test)]
#[path = "module_mail_tests.rs"]
mod tests;
