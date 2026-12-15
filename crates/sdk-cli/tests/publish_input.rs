//! The platform version file `publish` reads.

mod common;

use std::path::Path;

use common::dir;
use index_model::installation_hash;
use sdk_cli::publish::input::{parse, read, UPGRADE_FROM_FLOOR};

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn file(extra_module: &str) -> String {
    format!(
        r#"
version = "1.4.0"
upgrade_from = ">=1.3.0, <1.4.0"
notes = "What is new."

[rollout]
percent = 10
pilots = ["inst-0001"]

[modules.core]
version = "1.4.0"
package = "qd.tar.gz"
requires = ["lake"]

[modules.core.images]
api = "1.dkr.ecr.us-east-1.amazonaws.com/government-data/core/api@sha256:{DIGEST}"
{extra_module}
"#
    )
}

const LAKE: &str = r#"
[modules.lake-rustfs]
version = "0.9.0"
package = "packages/lake.tar.gz"
provides = ["lake"]

[modules.lake-rustfs.images]
rustfs = "1.dkr.ecr.us-east-1.amazonaws.com/government-data/lake-rustfs/rustfs@sha256:0000000000000000000000000000000000000000000000000000000000000000"
"#;

fn with_packages(name: &str) -> std::path::PathBuf {
    let d = dir(name);
    std::fs::write(d.join("qd.tar.gz"), b"core package").unwrap();
    std::fs::create_dir_all(d.join("packages")).unwrap();
    std::fs::write(d.join("packages/lake.tar.gz"), b"lake package").unwrap();
    d
}

#[test]
fn a_platform_version_is_read_with_its_packages_hashed_and_its_pilots_hidden() {
    let d = with_packages("input-ok");
    std::fs::write(d.join("1.4.0.toml"), file(LAKE)).unwrap();
    let r = read(&d.join("1.4.0.toml")).unwrap();
    let v = &r.version;
    assert_eq!(v.version.to_string(), "1.4.0");
    assert!(v.reversible && !v.urgent && !v.paused, "the defaults");
    assert_eq!(v.rollout.pilots, [installation_hash("inst-0001")]);
    assert_eq!(v.rollout.percent, 10);
    let qd = &v.modules["core"];
    assert_eq!(qd.requires, ["lake"]);
    assert_eq!(qd.package.key, "packages/core/1.4.0.tar.gz");
    assert_eq!(v.modules["lake-rustfs"].provides, ["lake"]);
    assert_eq!(
        v.modules["lake-rustfs"].package.key,
        "packages/lake-rustfs/0.9.0.tar.gz"
    );
    let lake = r
        .packages
        .iter()
        .find(|p| p.module == "lake-rustfs")
        .unwrap();
    assert_eq!(lake.bytes, b"lake package");
    assert_eq!(
        lake.sha256,
        hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b"lake package"))
    );
    assert_eq!(lake.sha256, v.modules["lake-rustfs"].package.sha256);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn an_unknown_field_a_bad_pilot_a_missing_package_or_a_bad_name_is_refused() {
    let d = with_packages("input-refused");
    let unknown = file("").replace("notes =", "comment = \"x\"\nnotes =");
    assert!(parse(&unknown, &d).unwrap_err().contains("comment"));
    let pilot = file("").replace("\"inst-0001\"", "\"../x\"");
    assert!(parse(&pilot, &d).unwrap_err().contains("pilot"));
    let missing = file("").replace("qd.tar.gz", "none.tar.gz");
    assert!(parse(&missing, &d).unwrap_err().contains("none.tar.gz"));
    let name = file("").replace("[modules.core", "[modules.\"../qd\"");
    assert!(parse(&name, &d).is_err());
    let reserved = file("").replace("[modules.core", "[modules.tools");
    assert!(parse(&reserved, &d).unwrap_err().contains("reserved"));
    assert!(parse(&file(""), Path::new("/nonexistent")).is_err());
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn an_upgrade_from_that_admits_a_version_below_the_floor_is_refused() {
    let d = with_packages("input-floor");
    assert_eq!(UPGRADE_FROM_FLOOR.to_string(), "1.1.5");
    let with = |req: &str| file("").replace(">=1.3.0, <1.4.0", req);
    for req in [
        "*",
        "<1.4.0",
        ">=1.1.4",
        ">=1.1.5-rc.1",
        ">1.1.5-alpha",
        "^1",
        "~1.1",
        "1.1.*",
        "=1.1.4",
        ">=1.0.0, <1.4.0",
    ] {
        let e = parse(&with(req), &d).unwrap_err();
        assert!(e.contains("below 1.1.5"), "{req}: {e}");
    }
    for req in [
        ">=1.1.5",
        ">1.1.4",
        ">1.1",
        "^1.1.5",
        "~1.2",
        "1.2.*",
        "=1.1.5",
        "<1.4.0, >=1.1.6",
    ] {
        parse(&with(req), &d).unwrap_or_else(|e| panic!("{req}: {e}"));
    }
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_last_supported_day_is_read_and_must_be_a_day() {
    let d = with_packages("input-support");
    let text = file("").replace("notes =", "supported_until = \"2027-06-30\"\nnotes =");
    let r = parse(&text, &d).unwrap();
    assert_eq!(r.version.supported_until.as_deref(), Some("2027-06-30"));
    assert_eq!(r.version.withdrawn, None, "never withdrawn when published");
    let bad = file("").replace("notes =", "supported_until = \"june\"\nnotes =");
    assert!(parse(&bad, &d).unwrap_err().contains("supported_until"));
    assert!(parse(&file(""), &d)
        .unwrap()
        .version
        .supported_until
        .is_none());
}
