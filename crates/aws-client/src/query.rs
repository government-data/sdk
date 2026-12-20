//! The AWS query protocol (form-encoded `Action=…` POSTs) of the few calls
//! the enrolment service and `qsdk` make (decision 0035): IAM's
//! `PutRolePolicy` and `GetRolePolicy` (the installations' download gate)
//! and SNS's `Publish` (alerts). And SES v2's `SendEmail` (REST JSON).

use std::rc::Rc;

use serde_json::json;

use crate::client::{Account, AwsError};
use crate::http::Request;
use crate::sigv4::uri_encode;

fn form(pairs: &[(&str, &str)]) -> Vec<u8> {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", uri_encode(k, false), uri_encode(v, false)))
        .collect::<Vec<_>>()
        .join("&")
        .into_bytes()
}

fn post(
    account: &Account,
    url: &str,
    service: &str,
    pairs: &[(&str, &str)],
    what: &str,
) -> Result<String, AwsError> {
    let mut request = Request::new("POST", url);
    request.headers.push((
        "content-type".into(),
        "application/x-www-form-urlencoded; charset=utf-8".into(),
    ));
    request.body = form(pairs);
    let r = account.send(service, request, what)?;
    Ok(String::from_utf8_lossy(&r.body).into_owned())
}

/// The text of the first `<tag>` element.
fn element(xml: &str, tag: &str) -> Option<String> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].to_string())
}

/// IAM, global: its account must sign for `us-east-1`.
#[derive(Debug, Clone)]
pub struct Iam {
    account: Rc<Account>,
}

impl Iam {
    pub fn new(account: Rc<Account>) -> Self {
        Self { account }
    }

    fn url(&self) -> String {
        match self.account.endpoint() {
            Some(e) => format!("{}/", e.url()),
            None => "https://iam.amazonaws.com/".into(),
        }
    }

    /// Write the role's inline policy `name`.
    pub fn put_role_policy(&self, role: &str, name: &str, document: &str) -> Result<(), AwsError> {
        let what = format!("IAM PutRolePolicy {role}/{name}");
        post(
            &self.account,
            &self.url(),
            "iam",
            &[
                ("Action", "PutRolePolicy"),
                ("Version", "2010-05-08"),
                ("RoleName", role),
                ("PolicyName", name),
                ("PolicyDocument", document),
            ],
            &what,
        )
        .map(|_| ())
    }

    /// The role's inline policy `name`, or `None` when it has none.
    pub fn get_role_policy(&self, role: &str, name: &str) -> Result<Option<String>, AwsError> {
        let what = format!("IAM GetRolePolicy {role}/{name}");
        match post(
            &self.account,
            &self.url(),
            "iam",
            &[
                ("Action", "GetRolePolicy"),
                ("Version", "2010-05-08"),
                ("RoleName", role),
                ("PolicyName", name),
            ],
            &what,
        ) {
            Ok(xml) => Ok(element(&xml, "PolicyDocument").map(|d| percent_decode(&d))),
            Err(AwsError::Failed(m)) if m.contains("NoSuchEntity") || m.contains(" 404") => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

/// IAM returns the document URL-encoded (and XML-escaped).
fn percent_decode(text: &str) -> String {
    let text = text
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    // On bytes: an escape is `%` and exactly two hex digits, a final one
    // included; anything else after `%` (a sign, a character of several
    // bytes) leaves the `%` as it is.
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => match (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            ) {
                (Some(hi), Some(lo)) => {
                    out.push((hi << 4) | lo);
                    i += 3;
                }
                _ => {
                    out.push(b'%');
                    i += 1;
                }
            },
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// An SNS topic in the account's region.
#[derive(Debug, Clone)]
pub struct Topic {
    account: Rc<Account>,
    arn: String,
}

impl Topic {
    pub fn new(account: Rc<Account>, arn: &str) -> Self {
        Self {
            account,
            arn: arn.into(),
        }
    }

    pub fn publish(&self, subject: &str, message: &str) -> Result<(), AwsError> {
        let url = format!("{}/", self.account.service_url("sns"));
        let subject: String = subject.chars().take(99).collect();
        post(
            &self.account,
            &url,
            "sns",
            &[
                ("Action", "Publish"),
                ("Version", "2010-03-31"),
                ("TopicArn", &self.arn),
                ("Subject", &subject),
                ("Message", message),
            ],
            &format!("SNS Publish to {}", self.arn),
        )
        .map(|_| ())
    }
}

/// SES v2 in the account's region, sending as `from`.
#[derive(Debug, Clone)]
pub struct Ses {
    account: Rc<Account>,
    from: String,
}

impl Ses {
    pub fn new(account: Rc<Account>, from: &str) -> Self {
        Self {
            account,
            from: from.into(),
        }
    }

    /// One plain-text e-mail.
    pub fn send(&self, to: &str, subject: &str, text: &str) -> Result<(), AwsError> {
        let url = format!(
            "{}/v2/email/outbound-emails",
            self.account.service_url("email")
        );
        let body = json!({
            "FromEmailAddress": self.from,
            "Destination": { "ToAddresses": [to] },
            "Content": { "Simple": {
                "Subject": { "Data": subject, "Charset": "UTF-8" },
                "Body": { "Text": { "Data": text, "Charset": "UTF-8" } },
            }},
        });
        let mut request = Request::new("POST", &url);
        request
            .headers
            .push(("content-type".into(), "application/json".into()));
        request.body = body.to_string().into_bytes();
        self.account
            .send("ses", request, "SES SendEmail")
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{account, FakeAws};

    fn encode(s: &str) -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                b => format!("%{b:02X}"),
            })
            .collect()
    }

    #[test]
    fn percent_decoding_reads_a_final_escape_and_only_two_hex_digits() {
        assert_eq!(percent_decode("a%7D"), "a}");
        assert_eq!(percent_decode("%+5x"), "%+5x".replace('+', " "));
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%é1"), "%é1");
        assert_eq!(percent_decode("%2"), "%2");
    }

    proptest::proptest! {
        #[test]
        fn percent_decoding_undoes_encoding(s in ".*") {
            proptest::prop_assert_eq!(percent_decode(&encode(&s)), s);
        }

        #[test]
        fn percent_decoding_never_panics(s in ".*") {
            let _ = percent_decode(&s);
        }

        #[test]
        fn percent_decoding_never_panics_near_escapes(s in "(%|[0-9a-fA-F+]|é|€|😀){0,8}") {
            let _ = percent_decode(&s);
        }
    }

    #[test]
    fn a_role_policy_is_written_form_encoded_to_the_global_endpoint() {
        let aws = FakeAws::default();
        aws.answer(
            "POST https://iam.amazonaws.com/",
            200,
            b"<PutRolePolicyResponse/>",
        );
        Iam::new(account(&aws))
            .put_role_policy("r", "gate", r#"{"a": "b/c"}"#)
            .unwrap();
        let sent = aws.sent.borrow();
        let body = String::from_utf8_lossy(&sent[0].body);
        assert!(body.contains("Action=PutRolePolicy"));
        assert!(body.contains("PolicyDocument=%7B%22a%22%3A%20%22b%2Fc%22%7D"));
        assert!(sent[0]
            .header("authorization")
            .unwrap()
            .contains("/iam/aws4_request"));
    }

    #[test]
    fn a_role_policy_is_read_back_decoded() {
        let aws = FakeAws::default();
        aws.answer(
            "POST /",
            200,
            b"<GetRolePolicyResult><PolicyDocument>%7B%22a%22%3A1%7D</PolicyDocument></GetRolePolicyResult>",
        );
        let doc = Iam::new(account(&aws))
            .get_role_policy("r", "gate")
            .unwrap();
        assert_eq!(doc.as_deref(), Some(r#"{"a":1}"#));
    }

    #[test]
    fn mail_goes_to_ses_v2() {
        let aws = FakeAws::default();
        aws.answer("POST /v2/email/outbound-emails", 200, b"{}");
        Ses::new(account(&aws), "no-reply@example.org")
            .send("a@example.org", "S", "T")
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&aws.sent.borrow()[0].body).unwrap();
        assert_eq!(body["Destination"]["ToAddresses"][0], "a@example.org");
        assert_eq!(body["FromEmailAddress"], "no-reply@example.org");
    }
}
