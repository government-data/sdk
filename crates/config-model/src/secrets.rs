//! The secret checks (decision 0024, points 2 and 15): a release never
//! carries a password, a token, a key or a connection string. A file is
//! refused when a line looks like one; the refusal names the file, the
//! line and the kind, never the text.
//!
//! The checks are deliberately broad: a key such as `password:` with a
//! value is refused even when the value is harmless. Sources are named
//! (`from.source`), never configured, so a release has no reason to carry
//! one.

use crate::Refusal;

/// Keys whose value is a credential or a connection, in YAML (`key:`) or in
/// JSON written as YAML (`"key":`).
const KEYS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "secret_key",
    "client_secret",
    "token",
    "access_token",
    "api_key",
    "apikey",
    "private_key",
    "aws_secret_access_key",
    "sqlalchemy_uri",
    "encrypted_extra",
    "masked_encrypted_extra",
    "server_cert",
];

/// Text that marks a credential wherever it is.
const MARKS: &[(&str, &str)] = &[
    ("-----BEGIN", "a PEM block"),
    ("ghp_", "a GitHub token"),
    ("github_pat_", "a GitHub token"),
    ("xoxb-", "a Slack token"),
    ("xoxp-", "a Slack token"),
    ("AKIA", "an AWS access key"),
    ("ASIA", "an AWS access key"),
];

/// Refuses `text` (the file `path`) when a line looks like a secret.
pub fn check(path: &str, text: &str) -> Result<(), Refusal> {
    for (i, line) in text.lines().enumerate() {
        if let Some(kind) = secret_in(line) {
            return Err(Refusal::Secret {
                path: path.to_string(),
                line: i + 1,
                kind,
            });
        }
    }
    Ok(())
}

/// What kind of secret `line` seems to carry.
fn secret_in(line: &str) -> Option<String> {
    if let Some(key) = keyed(line) {
        return Some(format!("the key {key}"));
    }
    for (mark, kind) in MARKS {
        if let Some(at) = line.find(mark) {
            if mark_is_token(line, at, mark) {
                return Some((*kind).to_string());
            }
        }
    }
    if has_jwt(line) {
        return Some("a JSON web token".into());
    }
    if has_url_password(line) {
        return Some("a URL with a password".into());
    }
    None
}

/// The credential key `line` sets to a value, if any.
fn keyed(line: &str) -> Option<&'static str> {
    let t = line.trim_start().trim_start_matches("- ").trim_start();
    let (key, value) = t.split_once(':')?;
    let key = key.trim().trim_matches('"').trim_matches('\'');
    let value = value.trim().trim_end_matches(',').trim();
    let empty = matches!(value, "" | "null" | "~" | "\"\"" | "''" | "{}" | "[]");
    let lower = key.to_ascii_lowercase();
    KEYS.iter()
        .find(|k| **k == lower)
        .filter(|_| !empty)
        .copied()
}

/// Whether the AWS marks start a key id (four letters then 16 capitals or
/// digits); other marks always count.
fn mark_is_token(line: &str, at: usize, mark: &str) -> bool {
    if !matches!(mark, "AKIA" | "ASIA") {
        return true;
    }
    let rest: Vec<char> = line[at + mark.len()..].chars().take(17).collect();
    rest.len() >= 16
        && rest[..16]
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && rest.get(16).is_none_or(|c| !c.is_ascii_alphanumeric())
}

/// A JWT: `eyJ` then three base64url parts of some length.
fn has_jwt(line: &str) -> bool {
    line.match_indices("eyJ").any(|(at, _)| {
        let token: String = line[at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        let parts: Vec<&str> = token.split('.').collect();
        parts.len() == 3 && parts.iter().all(|p| p.len() >= 8)
    })
}

/// A URL with a user and a password: `scheme://user:password@host`.
fn has_url_password(line: &str) -> bool {
    line.match_indices("://").any(|(at, _)| {
        let rest = &line[at + 3..];
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '/'))
            .unwrap_or(rest.len());
        let authority = &rest[..end];
        authority
            .split_once('@')
            .is_some_and(|(user, _)| user.contains(':'))
    })
}
