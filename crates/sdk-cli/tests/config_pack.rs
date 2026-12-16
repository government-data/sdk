//! `qsdk config pack` over a fixture repository of synthetic files: the
//! same tag gives the same bytes; what a release must not carry, a dirty
//! tree and a tag that is not `v<version.txt>` are refused.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use config_model::{Expected, Release};
use sdk_cli::config_pack::{pack, repository_from_url, write, Request};

const REPOSITORY: &str = "example-org/example-config";

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(ok.status.success(), "git {args:?}: {ok:?}");
}

fn put(dir: &Path, path: &str, text: &str) {
    let file = dir.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

/// A new repository named `name`: two datasets, rules, a dashboard's
/// export, a seed and scripts that never ship, committed and tagged v0.1.0.
fn fixture(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("config-pack")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    put(&dir, "version.txt", "0.1.0\n");
    put(&dir, "platform.txt", ">=0.1.0, <0.2.0\n");
    put(&dir, ".gitignore", "out/\n*.parquet\n");
    put(&dir, "catalog/datasets/people.yaml", "dataset: people\n");
    put(
        &dir,
        "catalog/datasets/advisors.yaml",
        "dataset: advisors\n",
    );
    put(&dir, "catalog/rules/people/Email.yaml", "dataset: people\n");
    put(
        &dir,
        "catalog/rules/advisors/Code.yaml",
        "dataset: advisors\n",
    );
    put(&dir, "superset/export/metadata.yaml", "version: 1.0.0\n");
    put(
        &dir,
        "superset/export/dashboards/a.yaml",
        "dashboard_title: A\n",
    );
    put(&dir, "superset/export/charts/a_1.yaml", "slice_name: One\n");
    put(&dir, "superset/export/datasets/a.yaml", "table_name: a\n");
    put(&dir, "superset/build_bundle.py", "print('a tool')\n");
    put(&dir, "seed/generate.py", "print('synthetic')\n");
    put(&dir, "seed/README.md", "# Seed\n");
    put(&dir, "seed/steps/0001-base.yaml", "description: tables\n");
    put(&dir, "seed/steps/notes.txt", "not a step\n");
    put(&dir, "scripts/import_catalog.sh", "echo dev only\n");
    commit_and_tag(&dir, "v0.1.0");
    dir
}

fn commit_and_tag(dir: &Path, tag: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", "configuration"]);
    git(dir, &["tag", tag]);
}

fn request(dir: &Path) -> Request {
    Request {
        repo: dir.to_path_buf(),
        repository: Some(REPOSITORY.into()),
        platform: None,
        check: false,
    }
}

/// The archive's members, by path.
fn members(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut out = BTreeMap::new();
    for entry in tar.entries().unwrap() {
        let mut entry = entry.unwrap();
        let h = entry.header();
        assert_eq!(h.mode().unwrap(), 0o644);
        assert_eq!((h.uid().unwrap(), h.gid().unwrap()), (0, 0));
        assert_eq!(h.entry_type(), tar::EntryType::Regular);
        let path = entry.path().unwrap().to_string_lossy().into_owned();
        let mut body = Vec::new();
        entry.read_to_end(&mut body).unwrap();
        out.insert(path, body);
    }
    out
}

#[test]
fn a_tag_packs_the_catalog_the_dashboards_and_the_seed_only() {
    let dir = fixture("whole");
    let packed = pack(&request(&dir)).unwrap();
    assert_eq!(packed.name, "configuration-0.1.0.tar.gz");
    let files = members(&packed.bytes);
    let paths: Vec<&str> = files.keys().map(String::as_str).collect();
    assert_eq!(
        paths,
        [
            "catalog/datasets/advisors.yaml",
            "catalog/datasets/people.yaml",
            "catalog/rules/advisors/Code.yaml",
            "catalog/rules/people/Email.yaml",
            "configuration.yaml",
            "dashboards/charts/a_1.yaml",
            "dashboards/dashboards/a.yaml",
            "dashboards/datasets/a.yaml",
            "dashboards/metadata.yaml",
            "seed/README.md",
            "seed/steps/0001-base.yaml",
        ]
    );
    // What the agent checks verifies.
    let release = Release::verify(
        files,
        &Expected {
            repository: Some(REPOSITORY.into()),
            platform: Some(semver::Version::new(0, 1, 2)),
        },
    )
    .unwrap();
    assert_eq!(release.manifest.source_tag, "v0.1.0");
    assert_eq!(release.manifest.source_commit.len(), 40);
    // The seed is listed with its hash, and no part of what is applied.
    assert!(release
        .manifest
        .files
        .iter()
        .any(|f| f.path == "seed/steps/0001-base.yaml"));
    assert_eq!(release.seed().len(), 2);
    assert_eq!(release.catalog().unwrap().len(), 2);
    let (archive, sums) = write(&packed, &dir.join("out")).unwrap();
    assert_eq!(std::fs::read(archive).unwrap(), packed.bytes);
    assert_eq!(
        std::fs::read_to_string(sums).unwrap(),
        format!("{}  configuration-0.1.0.tar.gz\n", packed.sha256)
    );
    // `out/` is ignored: packing again finds the tree clean.
    pack(&request(&dir)).unwrap();
}

#[test]
fn the_same_tag_gives_the_same_bytes() {
    let dir = fixture("same");
    let first = pack(&request(&dir)).unwrap();
    // A clone made later, files written at another time.
    let clone = dir.with_file_name("same-clone");
    let _ = std::fs::remove_dir_all(&clone);
    git(
        dir.parent().unwrap(),
        &[
            "clone",
            "-q",
            "--branch",
            "v0.1.0",
            dir.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    let second = pack(&request(&clone)).unwrap();
    assert_eq!(first.sha256, second.sha256);
    assert_eq!(first.bytes, second.bytes);
}

fn refused(dir: &Path) -> String {
    pack(&request(dir)).unwrap_err()
}

#[test]
fn a_database_in_the_export_is_refused() {
    let dir = fixture("database");
    put(
        &dir,
        "superset/export/databases/Quality_results.yaml",
        "database_name: x\n",
    );
    commit_and_tag(&dir, "v0.1.0-db");
    git(&dir, &["tag", "-f", "v0.1.0"]);
    assert!(refused(&dir).contains("database"), "{}", refused(&dir));
}

#[test]
fn an_env_file_and_data_files_are_refused() {
    for (name, path) in [
        ("env", "catalog/.env"),
        ("parquet", "catalog/datasets/people.parquet"),
        ("csv", "catalog/rules/people/rows.csv"),
    ] {
        let dir = fixture(name);
        put(&dir, path, "x\n");
        git(&dir, &["add", "-f", path]);
        git(&dir, &["commit", "-qm", "add"]);
        git(&dir, &["tag", "-f", "v0.1.0"]);
        assert!(
            refused(&dir).contains("not allowed"),
            "{path}: {}",
            refused(&dir)
        );
    }
}

#[test]
fn a_secret_is_refused() {
    let dir = fixture("secret");
    put(
        &dir,
        "superset/export/datasets/a.yaml",
        "table_name: a\npassword: x\n",
    );
    git(&dir, &["commit", "-qam", "secret"]);
    git(&dir, &["tag", "-f", "v0.1.0"]);
    assert!(refused(&dir).contains("looks like a secret"));
}

#[cfg(unix)]
#[test]
fn a_symlink_is_refused() {
    let dir = fixture("symlink");
    std::os::unix::fs::symlink("people.yaml", dir.join("catalog/datasets/link.yaml")).unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "link"]);
    git(&dir, &["tag", "-f", "v0.1.0"]);
    assert!(refused(&dir).contains("not a regular file"));
}

#[test]
fn a_dirty_tree_is_refused() {
    let dir = fixture("dirty");
    put(
        &dir,
        "catalog/rules/people/Email.yaml",
        "dataset: people\n# edited\n",
    );
    assert!(refused(&dir).contains("clean"));
}

#[test]
fn a_tag_that_is_not_v_version_is_refused() {
    let dir = fixture("tag");
    put(&dir, "version.txt", "0.2.0\n");
    git(&dir, &["commit", "-qam", "version"]);
    git(&dir, &["tag", "v0.1.1"]);
    assert!(refused(&dir).contains("not tagged v0.2.0"));
}

#[test]
fn check_needs_no_tag_and_sees_new_files() {
    let dir = fixture("check");
    put(&dir, "catalog/rules/people/New.yaml", "dataset: people\n");
    let req = Request {
        check: true,
        ..request(&dir)
    };
    let packed = pack(&req).unwrap();
    assert!(packed
        .manifest
        .files
        .iter()
        .any(|f| f.path == "catalog/rules/people/New.yaml"));
    put(&dir, "catalog/rules/people/New.yaml", "token: abc\n");
    assert!(pack(&req).unwrap_err().contains("secret"));
}

#[test]
fn the_repository_is_read_from_the_remote() {
    for url in [
        "https://github.com/example-org/example-config.git",
        "https://github.com/example-org/example-config",
        "git@github.com:example-org/example-config.git",
        "ssh://git@github.com/example-org/example-config",
    ] {
        assert_eq!(
            repository_from_url(url).as_deref(),
            Some(REPOSITORY),
            "{url}"
        );
    }
    assert_eq!(repository_from_url("/srv/repo"), None);
}
