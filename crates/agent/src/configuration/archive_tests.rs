//! The configuration archive's checks.

use super::*;
use tar::{Builder, Header};

fn targz(members: &[(&str, &[u8])]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = Builder::new(gz);
    for (name, body) in members {
        let mut h = Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, name, *body).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

#[test]
fn a_directory_with_a_files_name_is_refused() {
    for order in [["a", "a/b"], ["a/b", "a"]] {
        let bytes = targz(&[(order[0], b"1"), (order[1], b"2")]);
        let err = members(&bytes).unwrap_err();
        assert!(err.contains("a file and a directory"), "{order:?}: {err}");
    }
    let deep = targz(&[("x/y", b"1"), ("x/y/z/w", b"2")]);
    assert!(members(&deep).is_err());
    // Names that only share a beginning are not a directory of each other.
    let ok = targz(&[("a", b"1"), ("a-b/c", b"2"), ("ab", b"3")]);
    assert_eq!(members(&ok).unwrap().len(), 3);
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]
    /// Whatever paths an archive has, the files it gives are never one
    /// another's directory.
    #[test]
    fn no_file_is_another_files_directory(
        paths in proptest::collection::vec("[ab](/[ab]){0,3}", 1..6),
    ) {
        let entries: Vec<(&str, &[u8])> = paths.iter().map(|p| (p.as_str(), &b"x"[..])).collect();
        if let Ok(files) = members(&targz(&entries)) {
            for k in files.keys() {
                let under = format!("{k}/");
                proptest::prop_assert!(!files.keys().any(|o| o.starts_with(&under)), "{:?}", paths);
            }
        }
    }
}
