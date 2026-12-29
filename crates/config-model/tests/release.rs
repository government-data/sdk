//! A release's files checked against its manifest and the installation.

mod common;

use std::collections::BTreeMap;

use config_model::{sums, Expected, Refusal, Release, MANIFEST};

fn expected() -> Expected {
    Expected {
        repository: Some(common::REPOSITORY.into()),
        platform: Some(semver::Version::new(0, 1, 4)),
    }
}

fn verify(files: BTreeMap<String, Vec<u8>>) -> Result<Release, Refusal> {
    Release::verify(files, &expected())
}

#[test]
fn a_whole_release_verifies_and_groups_its_catalog() {
    let release = verify(common::archive(common::files())).unwrap();
    let catalog = release.catalog().unwrap();
    let names: Vec<&str> = catalog.iter().map(|d| d.dataset.as_str()).collect();
    assert_eq!(names, ["advisors", "people"]);
    let files: Vec<&str> = catalog[1].rules.iter().map(|(f, _)| f.as_str()).collect();
    assert_eq!(files, ["Email.yaml", "globals.yaml"]);
    let dashboards: Vec<&str> = release.dashboards().iter().map(|(p, _)| *p).collect();
    assert_eq!(dashboards.len(), 4);
    assert!(dashboards.contains(&"metadata.yaml"));
}

#[test]
fn the_seed_travels_but_is_no_part_of_the_catalog() {
    let mut files = common::files();
    let with_seed = {
        let mut f = files.clone();
        f.insert("seed/README.md".into(), b"# Seed\n".to_vec());
        f.insert(
            "seed/steps/0001-base.yaml".into(),
            b"description: tables\nsteps: []\n".to_vec(),
        );
        f
    };
    let release = verify(common::archive(with_seed)).unwrap();
    let seed: Vec<&str> = release.seed().iter().map(|(p, _)| *p).collect();
    assert_eq!(seed, ["seed/README.md", "seed/steps/0001-base.yaml"]);
    let without = verify(common::archive(std::mem::take(&mut files))).unwrap();
    assert_eq!(release.catalog().unwrap(), without.catalog().unwrap());
    assert_eq!(release.sources(), without.sources());
    assert_eq!(release.dashboards(), without.dashboards());
    assert!(without.seed().is_empty());
    let steps = release.seed_steps();
    assert_eq!(
        steps,
        [config_model::SeedStep {
            step: "0001-base".into(),
            description: "tables".into(),
        }]
    );
    assert!(without.seed_steps().is_empty());
}

#[test]
fn a_release_from_another_repository_is_refused() {
    let e = Expected {
        repository: Some("example-org/other-config".into()),
        ..expected()
    };
    assert!(matches!(
        Release::verify(common::archive(common::files()), &e),
        Err(Refusal::OtherRepository { .. })
    ));
}

#[test]
fn a_platform_outside_the_range_is_refused_naming_both() {
    let e = Expected {
        platform: Some(semver::Version::new(0, 2, 0)),
        ..expected()
    };
    let err = Release::verify(common::archive(common::files()), &e).unwrap_err();
    assert_eq!(
        err.to_string(),
        "the release was checked against platform >=0.1.0, <0.2.0; this installation runs 0.2.0"
    );
}

#[test]
fn a_file_edited_after_packing_is_refused() {
    let mut files = common::archive(common::files());
    files.insert(
        "catalog/rules/people/Email.yaml".into(),
        b"dataset: people\nrules: [edited]\n".to_vec(),
    );
    assert_eq!(
        verify(files).unwrap_err(),
        Refusal::Hash("catalog/rules/people/Email.yaml".into())
    );
}

#[test]
fn a_file_not_listed_or_missing_is_refused() {
    let mut files = common::archive(common::files());
    files.insert("catalog/rules/people/Extra.yaml".into(), b"a: 1\n".to_vec());
    assert!(matches!(verify(files), Err(Refusal::Unlisted(_))));
    let mut files = common::archive(common::files());
    files.remove("dashboards/metadata.yaml");
    assert!(matches!(verify(files), Err(Refusal::Missing(_))));
    let mut files = common::archive(common::files());
    files.remove(MANIFEST);
    assert!(matches!(verify(files), Err(Refusal::Missing(_))));
}

#[test]
fn rules_without_their_mapping_are_refused() {
    let mut files = common::files();
    files.remove("catalog/datasets/advisors.yaml");
    assert_eq!(
        verify(common::archive(files)).unwrap_err(),
        Refusal::NoMapping("advisors".into())
    );
}

#[test]
fn a_secret_is_refused_at_apply_too() {
    let mut files = common::files();
    files.insert(
        "dashboards/datasets/people_view.yaml".into(),
        b"table_name: x\nsqlalchemy_uri: trino://u:p@h/gold\n".to_vec(),
    );
    // The manifest is made by hand here: pack would refuse it first.
    let mut all = files.clone();
    let mut m = common::manifest(&common::files());
    for f in &mut m.files {
        f.sha256 = config_model::sha256_hex(&files[&f.path]);
    }
    all.insert(MANIFEST.into(), m.render().into_bytes());
    assert!(matches!(verify(all), Err(Refusal::Secret { .. })));
}

#[test]
fn sha256sums_is_read_as_sha256sum_writes_it() {
    let a = "a".repeat(64);
    let b = "B".repeat(64);
    let text = format!("{a}  configuration-0.3.0.tar.gz\n{b} *other.tar.gz\n");
    assert_eq!(
        sums::sum_for(&text, "configuration-0.3.0.tar.gz").unwrap(),
        a
    );
    assert_eq!(
        sums::sum_for(&text, "other.tar.gz").unwrap(),
        "b".repeat(64)
    );
    assert!(sums::sum_for(&text, "missing.tar.gz").is_err());
    assert!(sums::parse("abc  x.tar.gz\n").is_err());
    assert_eq!(sums::line("x.tar.gz", &a), format!("{a}  x.tar.gz\n"));
    sums::check(&a.to_uppercase(), &a).unwrap();
    assert!(matches!(sums::check(&a, &b), Err(Refusal::Checksum { .. })));
}
