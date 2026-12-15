//! The enrolment service's two calls the installer makes through the agent
//! (decision 0035, `docs/enrolment-api.md`): `/v1/redeem` (the token gives
//! the installation code) and `/v1/certificate` (the token and this
//! server's request give its certificate, then kept beside its key). The
//! service's address is kept beside them (`service-url`) for the agent's
//! renewal ([`crate::enrol_renew`]).

use std::time::Duration;

use serde_json::{json, Value};
use x509_cert::der::{DecodePem, Encode};

use crate::code::InstallationCode;
use crate::paths::Paths;

/// A refusal of the service, or no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub status: u16,
    pub error: String,
    pub message: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.status == 0 {
            write!(f, "the enrolment service did not answer: {}", self.message)
        } else {
            write!(
                f,
                "the enrolment service refused ({} {}): {}",
                self.status, self.error, self.message
            )
        }
    }
}

/// POST `body` to `url` + `path`; the JSON answer, or why not. 429 and 5xx
/// are tried again (three times, 10 and 30 seconds apart).
pub(crate) fn post(url: &str, path: &str, body: &Value) -> Result<Value, Refused> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .into();
    let target = format!("{}{path}", url.trim_end_matches('/'));
    if !target.starts_with("https://")
        && !target.starts_with("http://127.0.0.1")
        && !target.starts_with("http://localhost")
    {
        return Err(Refused {
            status: 0,
            error: "url".into(),
            message: format!("{url} is not https://"),
        });
    }
    let mut last = None;
    for wait in [0, 10, 30] {
        std::thread::sleep(Duration::from_secs(wait));
        match agent
            .post(&target)
            .header("content-type", "application/json")
            .send(body.to_string())
        {
            Err(e) => {
                last = Some(Refused {
                    status: 0,
                    error: "network".into(),
                    message: e.to_string(),
                })
            }
            Ok(mut r) => {
                let status = r.status().as_u16();
                let text = r.body_mut().read_to_string().unwrap_or_default();
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                if (200..300).contains(&status) {
                    return Ok(v);
                }
                let refused = Refused {
                    status,
                    error: v["error"].as_str().unwrap_or("refused").to_string(),
                    message: v["message"]
                        .as_str()
                        .unwrap_or(text.trim())
                        .chars()
                        .take(300)
                        .collect(),
                };
                if status != 429 && status < 500 {
                    return Err(refused);
                }
                last = Some(refused);
            }
        }
    }
    Err(last.unwrap_or(Refused {
        status: 0,
        error: "network".into(),
        message: "no answer".into(),
    }))
}

/// The token's installation code, checked.
pub fn redeem(url: &str, token: &str) -> Result<InstallationCode, String> {
    let token = crate::token::normalize(token)?;
    let v = post(url, "/v1/redeem", &json!({ "token": token })).map_err(|e| e.to_string())?;
    let text = v["code"]
        .as_str()
        .ok_or("the service's answer has no code")?;
    let code = InstallationCode::decode(text)?;
    if v["installation"].as_str() != Some(code.installation.as_str()) {
        return Err("the service's answer names another installation than its code".into());
    }
    Ok(code)
}

/// This server's certificate for `installation`: the key and request made
/// (or kept) by [`crate::enrol::run`], the certificate asked for with the
/// token, checked (this key, this installation) and written beside the key.
pub fn certificate(
    paths: &Paths,
    installation: &str,
    url: &str,
    token: &str,
) -> Result<String, String> {
    let token = crate::token::normalize(token)?;
    let enrolled = crate::enrol::run(paths, installation)?;
    let v = post(
        url,
        "/v1/certificate",
        &json!({ "token": token, "csr": enrolled.request_pem }),
    )
    .map_err(|e| e.to_string())?;
    let pem = v["certificate"]
        .as_str()
        .ok_or("the service's answer has no certificate")?;
    let cert = x509_cert::Certificate::from_pem(pem.as_bytes())
        .map_err(|e| format!("the service's certificate is not PEM: {e}"))?;
    let request = x509_cert::request::CertReq::from_pem(enrolled.request_pem.as_bytes())
        .map_err(|e| e.to_string())?;
    let ours = request
        .info
        .public_key
        .to_der()
        .map_err(|e| e.to_string())?;
    let theirs = cert
        .tbs_certificate
        .subject_public_key_info
        .to_der()
        .map_err(|e| e.to_string())?;
    if ours != theirs {
        return Err("the service's certificate is not for this server's key".into());
    }
    if cert.tbs_certificate.subject != crate::enrol::installation_subject(installation)? {
        return Err(format!(
            "the service's certificate does not name installation {installation}"
        ));
    }
    crate::enrol::write_replacing(&paths.certificate(), pem.as_bytes())?;
    crate::enrol::write_replacing(
        &crate::enrol_renew::service_url_file(paths),
        format!("{}\n", url.trim_end_matches('/')).as_bytes(),
    )?;
    Ok(v["serial"].as_str().unwrap_or_default().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_is_only_for_this_computer() {
        let e = post("http://example.org", "/v1/redeem", &json!({})).unwrap_err();
        assert!(e.message.contains("not https"));
    }
}
