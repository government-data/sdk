use super::*;

/// A P-256 public key made for this test, and what
/// `openssl pkey -pubin -outform DER | sha256sum` printed for it.
pub(crate) const KEY_PEM: &str = "-----BEGIN PUBLIC KEY-----
MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE6lsHzeWgMjG0dLMhOfqHj/eP/b1E
tfN8jZCIKtZj+iDnrkcox6f4theByuiXGkxI6z6wpXHVKDI2+7jBccJsDg==
-----END PUBLIC KEY-----
";
const KEY_SHA256: &str = "a0d9582582bbc829b93f3bf0a6213c5c8930f9735dd87f7607ac2d420452d14a";

fn example() -> InstallationCode {
    InstallationCode {
        v: 1,
        installation: new_id(1_764_374_400_000, [7; 10]),
        region: "us-east-1".into(),
        bucket: "government-data-releases-123456789012".into(),
        trust_anchor_arn: "arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/abc".into(),
        profile_arn: "arn:aws:rolesanywhere:us-east-1:123456789012:profile/def".into(),
        role_arn: "arn:aws:iam::123456789012:role/government-data-installation".into(),
        channel: "stable".into(),
        domain: "quality.example.org".into(),
        index_key_sha256: KEY_SHA256.into(),
    }
}

#[test]
fn a_code_decodes_to_what_was_encoded() {
    let code = example().encode().unwrap();
    assert!(code.starts_with(PREFIX));
    assert!(code
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
    assert_eq!(InstallationCode::decode(&code).unwrap(), example());
    assert_eq!(
        InstallationCode::decode(&format!("  {code}\n")).unwrap(),
        example()
    );
}

#[test]
fn ids_are_ulids_of_the_time_and_the_random_bits() {
    assert_eq!(new_id(0, [0; 10]), "qd-00000000000000000000000000");
    assert_eq!(
        new_id(u64::MAX, [0xff; 10]),
        "qd-7zzzzzzzzzzzzzzzzzzzzzzzzz"
    );
    // The ULID spec's example 01ARZ3NDEKTSV4RRFFQ69G5FAV: its time part.
    assert!(new_id(1_469_922_850_259, [0; 10]).starts_with("qd-01arz3ndek"));
    let early = new_id(1_764_374_400_000, [0xff; 10]);
    let later = new_id(1_764_374_400_001, [0; 10]);
    assert!(early < later);
    for id in [&early, &later] {
        assert!(is_generated_id(id), "{id}");
        crate::config::check_installation(id).unwrap();
    }
    assert!(!is_generated_id("qd-test-1"));
    assert!(!is_generated_id("qd-01ARZ3NDEKTSV4RRFFQ69G5FAV"));
    assert!(!is_generated_id("qd-81arz3ndektsv4rrffq69g5fav"));
    assert!(!is_generated_id("qd-01arz3ndektsv4rrffq69g5fa"));
}

#[test]
fn the_key_hash_is_openssl_s() {
    assert_eq!(key_sha256(KEY_PEM).unwrap(), KEY_SHA256);
    assert!(key_sha256("not a key").is_err());
}

#[test]
fn shell_lines_name_every_field_in_order() {
    let lines = example().shell_lines();
    let keys: Vec<_> = lines
        .lines()
        .map(|l| l.split_once('=').unwrap().0)
        .collect();
    assert_eq!(
        keys,
        [
            "installation",
            "region",
            "bucket",
            "trust_anchor_arn",
            "profile_arn",
            "role_arn",
            "channel",
            "domain",
            "index_key_sha256"
        ]
    );
    assert!(lines.contains("domain=quality.example.org\n"));
    assert!(!lines.contains(['"', '\'', '$', ' ']));
}

fn refused(change: impl FnOnce(&mut InstallationCode)) -> String {
    let mut code = example();
    change(&mut code);
    code.encode().unwrap_err()
}

#[test]
fn each_bad_field_is_refused() {
    assert!(refused(|c| c.v = 2).contains("format 2"));
    assert!(refused(|c| c.installation = ".x".into()).contains("installation"));
    assert!(refused(|c| c.region = "us east".into()).contains("region"));
    assert!(refused(|c| c.bucket = "B".into()).contains("bucket"));
    assert!(
        refused(|c| c.trust_anchor_arn = "arn:aws:iam::1:role/x".into()).contains("trust_anchor")
    );
    assert!(refused(|c| c.profile_arn = "x".into()).contains("profile"));
    assert!(refused(|c| c.role_arn = "x".into()).contains("role"));
    assert!(refused(|c| c.channel = "beta".into()).contains("channel"));
    assert!(refused(|c| c.domain = "Quality.example.org".into()).contains("domain"));
    assert!(refused(|c| c.domain = "a_b.example.org".into()).contains("domain"));
    assert!(refused(|c| c.domain = "-a.example.org".into()).contains("domain"));
    assert!(refused(|c| c.domain = format!("{}.org", "a.".repeat(126))).contains("domain"));
    assert!(refused(|c| c.domain = String::new()).contains("domain"));
    assert!(refused(|c| c.index_key_sha256 = KEY_SHA256.to_uppercase()).contains("index_key"));
    assert!(refused(|c| c.index_key_sha256 = "ab".into()).contains("index_key"));
}

#[test]
fn damaged_or_foreign_codes_are_refused() {
    let good = example().encode().unwrap();
    let body = good.strip_prefix(PREFIX).unwrap();
    let err = |s: &str| InstallationCode::decode(s).unwrap_err();
    assert!(err("qdj_abc").contains("not an installation code"));
    assert!(err(&format!("qdc2-{body}")).contains("format \"2\""));
    assert!(err(&format!("{good}=")).contains("base64url"));
    assert!(err(&format!("{PREFIX}{}", &body[..body.len() - 4])).contains("damaged"));
    let json = |s: &str| format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(s));
    assert!(err(&json("{}")).contains("damaged"));
    let mut extra: serde_json::Value = serde_json::to_value(example()).unwrap();
    extra["more"] = "x".into();
    assert!(err(&json(&extra.to_string())).contains("unknown field"));
    let mut v2 = serde_json::to_value(example()).unwrap();
    v2["v"] = 2.into();
    assert!(err(&json(&v2.to_string())).contains("format 2"));
}

#[test]
fn show_prints_the_lines_of_a_good_code_only() {
    let code = example().encode().unwrap();
    assert_eq!(show(&code).unwrap(), example().shell_lines());
    assert!(show("qdc1-!!").is_err());
}
