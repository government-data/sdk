//! The downgrade guard's comparison: semantic versioning's precedence,
//! pre-releases and build metadata included; what does not parse is never
//! newer nor older.

use crate::engine::is_newer;
use proptest::prelude::*;
use semver::{BuildMetadata, Prerelease, Version};
use std::cmp::Ordering;

fn ident() -> impl Strategy<Value = String> {
    prop_oneof!["(0|[1-9][0-9]{0,3})", "[a-z][a-z0-9-]{0,5}",]
}

fn version() -> impl Strategy<Value = Version> {
    (
        0u64..4,
        0u64..4,
        0u64..4,
        proptest::collection::vec(ident(), 0..3),
        proptest::collection::vec("[a-z0-9]{1,4}", 0..2),
    )
        .prop_map(|(major, minor, patch, pre, build)| Version {
            major,
            minor,
            patch,
            pre: Prerelease::new(&pre.join(".")).unwrap(),
            build: BuildMetadata::new(&build.join(".")).unwrap(),
        })
}

proptest! {
    #[test]
    fn is_newer_follows_semver_precedence(a in version(), b in version()) {
        let want = a.cmp_precedence(&b) == Ordering::Greater;
        prop_assert_eq!(is_newer(&a.to_string(), &b.to_string()), want, "{} vs {}", a, b);
    }

    #[test]
    fn nothing_unparseable_is_newer_or_lets_anything_in(a in version(), junk in "[a-z ]{0,6}") {
        prop_assert!(!is_newer(&junk, &a.to_string()));
        prop_assert!(!is_newer(&a.to_string(), &junk));
    }
}

#[test]
fn a_pre_release_installation_is_not_downgraded() {
    assert!(!is_newer("1.1.0", "1.2.0-rc.1"));
    assert!(is_newer("1.2.0", "1.2.0-rc.1"));
    assert!(is_newer("1.2.0-rc.2", "1.2.0-rc.1"));
    assert!(!is_newer("1.2.0-rc.1", "1.2.0"));
    assert!(
        !is_newer("1.2.0+build.2", "1.2.0"),
        "build metadata is no newer"
    );
}

/// The published index's versions (plain `X.Y.Z`) are compared as before.
#[test]
fn the_published_versions_order_as_before() {
    let published = ["1.4.0", "1.4.1", "1.4.2", "1.4.3"];
    for (i, a) in published.iter().enumerate() {
        for (j, b) in published.iter().enumerate() {
            assert_eq!(is_newer(a, b), i > j, "{a} vs {b}");
        }
    }
    assert!(is_newer("v1.4.3", "1.4.2"), "a leading v is still read");
    assert!(is_newer("1.10.0", "1.9.9"));
}
