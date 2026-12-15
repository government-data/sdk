//! `qsdk new-installation` from an outputs file of invented values.

use agent::code::{self, InstallationCode};
use sdk_cli::new_installation::{default_outputs, make, Request};

/// A P-256 public key made for these tests, and its DER's SHA-256 as
/// `openssl pkey -pubin -outform DER | sha256sum` printed it.
const KEY_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE6lsHzeWgMjG0dLMhOfqHj/eP/b1E\ntfN8jZCIKtZj+iDnrkcox6f4theByuiXGkxI6z6wpXHVKDI2+7jBccJsDg==\n-----END PUBLIC KEY-----\n";
const KEY_SHA256: &str = "a0d9582582bbc829b93f3bf0a6213c5c8930f9735dd87f7607ac2d420452d14a";

fn outputs() -> serde_json::Value {
    let out = |v: &str| serde_json::json!({"sensitive": false, "type": "string", "value": v});
    serde_json::json!({
        "releases_bucket": out("government-data-releases-123456789012"),
        "trust_anchor_arn": out("arn:aws:rolesanywhere:eu-west-1:123456789012:trust-anchor/abc"),
        "profile_arn": out("arn:aws:rolesanywhere:eu-west-1:123456789012:profile/def"),
        "installation_role_arn": out("arn:aws:iam::123456789012:role/government-data-installation"),
        "index_public_key_pem": out(KEY_PEM),
        "publish_role_arn": out("arn:aws:iam::123456789012:role/other"),
    })
}

fn request(domain: &str) -> Request<'_> {
    Request {
        domain,
        channel: "stable",
        millis: 1_764_374_400_000,
        random: [9; 10],
    }
}

#[test]
fn the_code_carries_the_outputs_the_domain_and_a_new_id() {
    let made = make(&outputs().to_string(), &request(" Quality.Example.org ")).unwrap();
    assert!(code::is_generated_id(&made.installation));
    assert_eq!(made.region, "eu-west-1");
    assert_eq!(made.bucket, "government-data-releases-123456789012");
    assert_eq!(
        made.role_arn,
        "arn:aws:iam::123456789012:role/government-data-installation"
    );
    assert_eq!(made.domain, "quality.example.org");
    assert_eq!(made.channel, "stable");
    assert_eq!(made.index_key_sha256, KEY_SHA256);
    let text = made.encode().unwrap();
    assert_eq!(InstallationCode::decode(&text).unwrap(), made);
}

#[test]
fn two_codes_get_two_ids() {
    let a = make(&outputs().to_string(), &request("q.example.org")).unwrap();
    let mut other = request("q.example.org");
    other.random = [10; 10];
    let b = make(&outputs().to_string(), &other).unwrap();
    assert_ne!(a.installation, b.installation);
}

#[test]
fn a_missing_output_or_a_bad_value_is_refused() {
    let mut o = outputs();
    o.as_object_mut().unwrap().remove("profile_arn");
    let err = make(&o.to_string(), &request("q.example.org")).unwrap_err();
    assert!(
        err.contains("profile_arn") && err.contains("terraform"),
        "{err}"
    );
    assert!(make("not json", &request("q.example.org"))
        .unwrap_err()
        .contains("JSON"));
    let mut o = outputs();
    o["index_public_key_pem"]["value"] = "nope".into();
    assert!(make(&o.to_string(), &request("q.example.org"))
        .unwrap_err()
        .contains("index_public_key_pem"));
    assert!(make(&outputs().to_string(), &request("a_b.example.org"))
        .unwrap_err()
        .contains("domain"));
    let mut beta = request("q.example.org");
    beta.channel = "beta";
    assert!(make(&outputs().to_string(), &beta)
        .unwrap_err()
        .contains("channel"));
}

#[test]
fn the_outputs_file_defaults_under_home() {
    let p = default_outputs(Some("/home/op".as_ref())).unwrap();
    assert_eq!(p, std::path::Path::new("/home/op/.config/qsdk/aws.json"));
    assert!(default_outputs(None).is_err());
}

#[test]
fn the_enrolment_services_trust_anchor_is_named_once_there() {
    let mut o = outputs();
    let kms = "arn:aws:rolesanywhere:eu-west-1:123456789012:trust-anchor/kms";
    o["enrolment_trust_anchor_arn"] = serde_json::json!({"value": kms});
    assert_eq!(
        make(&o.to_string(), &request("q.example.org"))
            .unwrap()
            .trust_anchor_arn,
        kms
    );
    o["enrolment_trust_anchor_arn"] = serde_json::json!({"value": ""});
    assert!(make(&o.to_string(), &request("q.example.org"))
        .unwrap()
        .trust_anchor_arn
        .ends_with("/abc"));
}
