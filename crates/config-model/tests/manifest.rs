//! `configuration.yaml`: read, checked and written the same way each time.

mod common;

use config_model::{Manifest, Refusal};

fn rendered() -> String {
    common::manifest(&common::files()).render()
}

fn malformed(text: &str) -> String {
    match Manifest::parse(text) {
        Err(Refusal::Malformed(why)) => why,
        other => panic!("expected Malformed, got {other:?}"),
    }
}

#[test]
fn a_rendered_manifest_reads_back_the_same() {
    let m = common::manifest(&common::files());
    let text = m.render();
    assert_eq!(Manifest::parse(&text).unwrap(), m);
    assert_eq!(text, m.render(), "the same values, the same text");
    assert!(text.starts_with("format: 1\nrepository: \"example-org/example-config\"\n"));
}

#[test]
fn an_unknown_format_is_refused_by_number() {
    let text = rendered().replace("format: 1", "format: 2");
    assert_eq!(
        Manifest::parse(&text).unwrap_err(),
        Refusal::UnsupportedFormat(2)
    );
}

#[test]
fn the_tag_must_be_v_and_the_version() {
    let text = rendered().replace("source_tag: \"v0.3.0\"", "source_tag: \"v0.3.1\"");
    assert!(malformed(&text).contains("source_tag"));
}

#[test]
fn the_repository_is_owner_and_name() {
    let text = rendered().replace("example-org/example-config", "example-config");
    assert!(malformed(&text).contains("owner/name"));
}

#[test]
fn the_commit_is_a_hash() {
    let text = rendered().replace(common::COMMIT, "main");
    assert!(malformed(&text).contains("source_commit"));
}

#[test]
fn files_are_sorted_and_listed_once() {
    let mut m = common::manifest(&common::files());
    m.files.swap(0, 1);
    assert!(malformed(&m.render()).contains("not sorted"));
    let mut m = common::manifest(&common::files());
    m.files.push(m.files[m.files.len() - 1].clone());
    assert!(malformed(&m.render()).contains("not sorted"));
}

#[test]
fn a_listed_file_outside_the_allowlist_is_refused() {
    let mut m = common::manifest(&common::files());
    m.files[0].path = "seed/people.yaml".into();
    m.files.sort_by(|a, b| a.path.cmp(&b.path));
    assert!(matches!(
        Manifest::parse(&m.render()),
        Err(Refusal::NotAllowed { .. })
    ));
}

#[test]
fn unknown_keys_are_refused() {
    let text = rendered().replace("format: 1\n", "format: 1\nsigned: true\n");
    malformed(&text);
}
