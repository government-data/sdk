//! A synthetic release: two datasets, one referencing the other, and a
//! dashboard. No entity's data.
#![allow(dead_code, unreachable_pub)]

use std::collections::BTreeMap;

use config_model::{hashes, Manifest, MANIFEST};

pub const REPOSITORY: &str = "example-org/example-config";
pub const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// The release's files without the manifest.
pub fn files() -> BTreeMap<String, Vec<u8>> {
    [
        (
            "catalog/datasets/people.yaml",
            "dataset: people\nfields: []\n",
        ),
        (
            "catalog/datasets/advisors.yaml",
            "dataset: advisors\nfields: []\n",
        ),
        (
            "catalog/rules/people/Email.yaml",
            "dataset: people\nrules: []\n",
        ),
        (
            "catalog/rules/people/globals.yaml",
            "dataset: people\nlists: {}\n",
        ),
        (
            "catalog/rules/advisors/Code.yaml",
            "dataset: advisors\nrules: []\n",
        ),
        (
            "dashboards/metadata.yaml",
            "version: 1.0.0\ntype: Dashboard\n",
        ),
        (
            "dashboards/dashboards/overview.yaml",
            "dashboard_title: Overview\n",
        ),
        ("dashboards/charts/overview_1.yaml", "slice_name: Count\n"),
        (
            "dashboards/datasets/people_view.yaml",
            "table_name: people_view\n",
        ),
    ]
    .into_iter()
    .map(|(p, b)| (p.to_string(), b.as_bytes().to_vec()))
    .collect()
}

/// The manifest of `files`.
pub fn manifest(files: &BTreeMap<String, Vec<u8>>) -> Manifest {
    Manifest {
        repository: REPOSITORY.into(),
        version: semver::Version::new(0, 3, 0),
        source_tag: "v0.3.0".into(),
        source_commit: COMMIT.into(),
        platform: semver::VersionReq::parse(">=0.1.0, <0.2.0").unwrap(),
        files: hashes(files).unwrap(),
    }
}

/// `files` with their manifest: a whole archive's content.
pub fn archive(files: BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
    let mut all = files.clone();
    all.insert(MANIFEST.into(), manifest(&files).render().into_bytes());
    all
}
