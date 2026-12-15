//! The release origin's generic form (decision 0033): any store, any
//! registry, the AWS form a special case that keeps its fingerprint, and an
//! index carrying it still read by agents built before it.

mod common;

use common::{bytes, index, platform, sign};
use index_model::{Location, Origin, ReleaseOrigin, RolesAnywhere};
use serde_json::{json, Value};

fn legacy() -> Origin {
    Origin {
        region: "eu-west-1".into(),
        bucket: "gd-releases-210987654321".into(),
        trust_anchor_arn: "arn:aws:rolesanywhere:eu-west-1:210987654321:trust-anchor/t".into(),
        profile_arn: "arn:aws:rolesanywhere:eu-west-1:210987654321:profile/p".into(),
        role_arn: "arn:aws:iam::210987654321:role/gd-installation".into(),
        index_key: None,
        at: "2026-12-10T10:00:00Z".into(),
        note: "moved".into(),
    }
}

fn https() -> ReleaseOrigin {
    ReleaseOrigin {
        url: "https://releases.example.org/government-data".into(),
        auth: "none".into(),
        registry: "registry.example.org:5000/government-data".into(),
        registry_auth: String::new(),
        registry_username: String::new(),
        region: None,
        endpoint: None,
        roles_anywhere: None,
        index_key: None,
        at: String::new(),
        note: String::new(),
    }
}

#[test]
fn the_aws_form_maps_both_ways_and_keeps_its_fingerprint() {
    let o = legacy();
    let g = ReleaseOrigin::from_legacy(&o);
    g.validate().unwrap();
    assert_eq!(g.url, "s3://gd-releases-210987654321");
    assert_eq!(g.registry_kind(), "ecr");
    assert_eq!(
        g.aws_registry(),
        "210987654321.dkr.ecr.eu-west-1.amazonaws.com"
    );
    assert_eq!(g.legacy().unwrap(), o);
    assert_eq!(g.fingerprint(), o.fingerprint());
    // With a prefix it is no longer the AWS form.
    let mut p = g.clone();
    p.url.push_str("/releases");
    assert!(p.legacy().is_none());
    assert_ne!(p.fingerprint(), o.fingerprint());
    assert!(!p.same_place(&g));
    assert_eq!(
        p.location().unwrap(),
        Location::S3 {
            bucket: "gd-releases-210987654321".into(),
            prefix: "releases".into()
        }
    );
}

#[test]
fn every_kind_of_origin_validates_and_wrong_ones_are_named() {
    https().validate().unwrap();
    let mut mtls = https();
    mtls.auth = "mtls".into();
    mtls.registry_auth = "basic".into();
    mtls.registry_username = "puller".into();
    mtls.validate().unwrap();
    let s3 = ReleaseOrigin {
        url: "s3://qd-releases/stable-path".into(),
        auth: "access-key".into(),
        endpoint: Some("http://127.0.0.1:9000".into()),
        region: Some("us-east-1".into()),
        ..https()
    };
    s3.validate().unwrap();
    for (change, says) in [
        (
            Box::new(|o: &mut ReleaseOrigin| o.url = "ftp://x/y".into())
                as Box<dyn Fn(&mut ReleaseOrigin)>,
            "url",
        ),
        (Box::new(|o| o.url = "https://h/a/../b".into()), "path"),
        (Box::new(|o| o.url = "https://u@h/a".into()), "host"),
        (Box::new(|o| o.url = "s3://Bad_Bucket".into()), "bucket"),
        (Box::new(|o| o.auth = "roles-anywhere".into()), "auth"),
        (
            Box::new(|o| o.registry = String::new()),
            "registry is required",
        ),
        (
            Box::new(|o| o.registry = "Reg.example/UP".into()),
            "registry",
        ),
        (Box::new(|o| o.registry_auth = "ecr".into()), "ecr"),
        (
            Box::new(|o| o.registry_auth = "token".into()),
            "registry_auth",
        ),
        (
            Box::new(|o| o.registry_auth = "basic".into()),
            "registry_username",
        ),
        (
            Box::new(|o| o.endpoint = Some("http://m:9000".into())),
            "endpoint",
        ),
        (
            Box::new(|o| {
                o.roles_anywhere = Some(RolesAnywhere {
                    trust_anchor_arn: "a".into(),
                    profile_arn: "b".into(),
                    role_arn: "c".into(),
                })
            }),
            "Roles Anywhere",
        ),
    ] {
        let mut o = https();
        change(&mut o);
        let err = o.validate().unwrap_err();
        assert!(err.contains(says), "{says}: {err}");
    }
}

fn moved_generic(target: &ReleaseOrigin) -> Value {
    let mut i = index(8, vec![platform("1.4.0", "*", 100)]);
    i["moved_to_origin"] = serde_json::to_value(target).unwrap();
    i
}

#[test]
fn a_generic_move_is_signed_with_the_index_and_preferred() {
    let b = bytes(&moved_generic(&https()));
    let i = index_model::verify(&b, &sign(1, &b), &common::index_key(1)).unwrap();
    assert_eq!(i.moved_to, None);
    assert_eq!(i.announced_move().unwrap(), https());
    let forged = String::from_utf8(b.clone())
        .unwrap()
        .replace("releases.example.org", "evil.example.org")
        .into_bytes();
    assert!(index_model::verify(&forged, &sign(1, &b), &common::index_key(1)).is_err());
    // The AWS form alone is read as the generic one.
    let mut i2 = index(9, vec![platform("1.4.0", "*", 100)]);
    i2["moved_to"] = serde_json::to_value(legacy()).unwrap();
    let parsed = index_model::Index::parse(&bytes(&i2)).unwrap();
    assert_eq!(
        parsed.announced_move().unwrap(),
        ReleaseOrigin::from_legacy(&legacy())
    );
}

/// A generic move an agent of this SDK does not understand (a later
/// authentication kind) does not make it refuse the index.
#[test]
fn an_unknown_kind_does_not_refuse_the_index() {
    let mut o = https();
    o.auth = "oidc-later".into();
    let i = index_model::Index::parse(&bytes(&moved_generic(&o))).unwrap();
    assert!(i.announced_move().unwrap().validate().is_err());
}

/// What agents built before decision 0033 read. One of decision 0032
/// knows `moved_to` (all its fields required) and not `moved_to_origin`;
/// one older knows neither. Both read an index carrying the generic move
/// and keep reading this origin.
#[test]
fn agents_older_than_the_generic_form_read_the_index() {
    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct Agent0032 {
        format: u32,
        channel: index_model::Channel,
        sequence: u64,
        published_at: String,
        versions: Vec<index_model::PlatformVersion>,
        #[serde(default)]
        moved_to: Option<Origin>,
    }
    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct Agent0031 {
        format: u32,
        channel: index_model::Channel,
        sequence: u64,
        published_at: String,
        versions: Vec<index_model::PlatformVersion>,
    }
    let b = bytes(&moved_generic(&https()));
    let a: Agent0032 = serde_json::from_slice(&b).unwrap();
    assert!(a.moved_to.is_none());
    assert_eq!(a.sequence, 8);
    let o: Agent0031 = serde_json::from_slice(&b).unwrap();
    assert_eq!(o.versions.len(), 1);
    // An index as a new qsdk writes it for an AWS-form move: moved_to only.
    let mut i = index(9, vec![platform("1.4.0", "*", 100)]);
    i["moved_to"] = json!(legacy());
    let a: Agent0032 = serde_json::from_slice(&bytes(&i)).unwrap();
    assert_eq!(a.moved_to.unwrap(), legacy());
    assert_eq!(index_model::FORMAT, 1);
}
