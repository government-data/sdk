//! The release origin's move (decision 0032): a signed `moved_to`, read by
//! a new agent, ignored by an old one.

mod common;

use common::{bytes, index, platform, sign, signing_key};
use index_model::{Index, IndexError, Origin};
use p256::pkcs8::{EncodePublicKey, LineEnding};
use serde_json::{json, Value};

fn pem(seed: u8) -> String {
    signing_key(seed)
        .verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .unwrap()
}

fn moved(key: Option<String>) -> Value {
    let mut i = index(7, vec![platform("1.4.0", "*", 100)]);
    i["moved_to"] = json!({
        "region": "eu-west-1",
        "bucket": "gd-releases-210987654321",
        "trust_anchor_arn": "arn:aws:rolesanywhere:eu-west-1:210987654321:trust-anchor/t",
        "profile_arn": "arn:aws:rolesanywhere:eu-west-1:210987654321:profile/p",
        "role_arn": "arn:aws:iam::210987654321:role/gd-installation",
        "index_key": key,
        "at": "2026-12-10T10:00:00Z",
        "note": "the releases move to the new account",
    });
    i
}

#[test]
fn a_signed_move_is_read_with_its_key() {
    let b = bytes(&moved(Some(pem(9))));
    let i = index_model::verify(&b, &sign(1, &b), &common::index_key(1)).unwrap();
    let o = i.moved_to.unwrap();
    assert_eq!(o.bucket, "gd-releases-210987654321");
    assert_eq!(o.account(), "210987654321");
    assert!(o.index_key.is_some());
    assert_eq!(o.fingerprint().len(), 16);
}

#[test]
fn a_move_changed_after_signing_does_not_verify() {
    let b = bytes(&moved(None));
    let sig = sign(1, &b);
    let forged = String::from_utf8(b)
        .unwrap()
        .replace("gd-releases-210987654321", "evil-releases-1")
        .into_bytes();
    assert_eq!(
        index_model::verify(&forged, &sig, &common::index_key(1)).unwrap_err(),
        IndexError::BadSignature
    );
}

#[test]
fn a_move_an_agent_could_not_use_is_refused() {
    for (field, value) in [
        ("region", json!("EU West")),
        ("bucket", json!("Bad_Bucket")),
        ("role_arn", json!("arn:aws:sts::1:role/x")),
        ("profile_arn", json!("arn:aws:iam::1:profile/x")),
        (
            "index_key",
            json!("-----BEGIN PUBLIC KEY-----\nnot a key\n-----END PUBLIC KEY-----"),
        ),
    ] {
        let mut i = moved(None);
        i["moved_to"][field] = value;
        let err = Index::parse(&bytes(&i)).unwrap_err();
        assert!(
            matches!(&err, IndexError::Invalid(m) if m.contains("moved_to") && m.contains(field)),
            "{field}: {err}"
        );
    }
}

#[test]
fn an_index_without_a_move_has_none_and_writes_none() {
    let i = Index::parse(&bytes(&index(1, vec![platform("1.4.0", "*", 100)]))).unwrap();
    assert_eq!(i.moved_to, None);
    let out = serde_json::to_string(&i).unwrap();
    assert!(!out.contains("moved_to"), "{out}");
}

/// What an agent built before decision 0032 reads: the index's model as it
/// was, without `moved_to`. serde keeps ignoring a field it does not know
/// (no `deny_unknown_fields`), so an old agent reads the moved index and
/// goes on with this origin.
#[test]
fn an_agent_older_than_the_move_reads_the_index_as_before() {
    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct OldIndex {
        format: u32,
        channel: index_model::Channel,
        sequence: u64,
        published_at: String,
        versions: Vec<index_model::PlatformVersion>,
    }
    let b = bytes(&moved(Some(pem(9))));
    let old: OldIndex = serde_json::from_slice(&b).unwrap();
    assert_eq!(old.sequence, 7);
    assert_eq!(old.versions.len(), 1);
    // And the format is still the one every agent reads.
    assert_eq!(index_model::FORMAT, 1);
    let o: Origin = serde_json::from_value(moved(None)["moved_to"].clone()).unwrap();
    assert!(o.same_place(&o.clone()));
}
