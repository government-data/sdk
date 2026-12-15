//! `qsdk new-installation` (decision 0018): a new installation's code, made
//! whole here. The operator gives the domain; the id is generated and
//! everything else comes from the release side's Terraform outputs, saved
//! once with `terraform -chdir=infra/aws output -json`.

use std::ffi::OsStr;
use std::path::PathBuf;

use agent::code::{self, InstallationCode};

/// The Terraform outputs this reads, as `terraform output -json` writes
/// them: each `{"value": …}`.
const OUTPUTS: [&str; 5] = [
    "releases_bucket",
    "trust_anchor_arn",
    "profile_arn",
    "installation_role_arn",
    "index_public_key_pem",
];

/// What the operator chooses.
#[derive(Debug, Clone)]
pub struct Request<'a> {
    pub domain: &'a str,
    pub channel: &'a str,
    /// Milliseconds since the epoch and 80 random bits, for the id.
    pub millis: u64,
    pub random: [u8; 10],
}

/// The default outputs file: `~/.config/qsdk/aws.json`.
pub fn default_outputs(home: Option<&OsStr>) -> Result<PathBuf, String> {
    match home {
        Some(home) if !home.is_empty() => Ok(PathBuf::from(home).join(".config/qsdk/aws.json")),
        _ => Err("--outputs is required: HOME is not set for its default".into()),
    }
}

/// The code, from the outputs' JSON text and the request.
pub fn make(outputs_json: &str, request: &Request<'_>) -> Result<InstallationCode, String> {
    let outputs: serde_json::Value = serde_json::from_str(outputs_json)
        .map_err(|e| format!("the outputs file is not `terraform output -json`'s JSON: {e}"))?;
    let value = |name: &str| -> Result<String, String> {
        outputs
            .get(name)
            .and_then(|o| o.get("value"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or(format!(
                "the outputs file has no {name}: save `terraform -chdir=infra/aws output -json` to it"
            ))
    };
    let [bucket, trust_anchor_arn, profile_arn, role_arn, key_pem] = OUTPUTS.map(value);
    // The enrolment service's CA (decision 0035) has its own trust anchor:
    // a code names it once Terraform made it.
    let trust_anchor_arn = value("enrolment_trust_anchor_arn")
        .ok()
        .filter(|a| !a.is_empty())
        .map_or(trust_anchor_arn, Ok)?;
    let region = trust_anchor_arn
        .split(':')
        .nth(3)
        .filter(|r| !r.is_empty())
        .ok_or("trust_anchor_arn is not a Roles Anywhere ARN")?
        .to_string();
    let code = InstallationCode {
        v: code::FORMAT,
        installation: code::new_id(request.millis, request.random),
        region,
        bucket: bucket?,
        trust_anchor_arn,
        profile_arn: profile_arn?,
        role_arn: role_arn?,
        channel: request.channel.to_string(),
        domain: request.domain.trim().to_ascii_lowercase(),
        index_key_sha256: code::key_sha256(&key_pem?)
            .map_err(|e| format!("index_public_key_pem: {e}"))?,
    };
    code.check()?;
    Ok(code)
}
