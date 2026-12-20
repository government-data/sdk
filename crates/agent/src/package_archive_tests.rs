//! Packages made here with the `tar` crate, under a test directory.

use std::os::unix::fs::PermissionsExt;

use super::*;

pub(crate) fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("agent-archive-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A package at `dir/<version>.tar.gz` with `members` (path, text, mode).
pub(crate) fn package(dir: &Path, version: &str, members: &[(&str, &str, u32)]) -> PathBuf {
    let path = dir.join(format!("{version}.tar.gz"));
    let mut tar = Builder::new(GzEncoder::new(
        File::create(&path).unwrap(),
        flate2::Compression::default(),
    ));
    for (name, text, mode) in members {
        let mut h = Header::new_gnu();
        h.set_size(text.len() as u64);
        h.set_mode(*mode);
        h.set_cksum();
        tar.append_data(&mut h, name, text.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    path
}

#[test]
fn a_package_is_listed_extracted_with_its_modes_and_packed_back() {
    let d = dir("roundtrip");
    let p = package(
        &d,
        "1.3.0",
        &[
            ("compose.yml", "v1", 0o600),
            ("./bin/run", "#!/bin/sh", 0o750),
        ],
    );
    assert_eq!(listing(&p).unwrap(), ["bin/run", "compose.yml"]);
    extract(&p, &d.join("out")).unwrap();
    let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(d.join("out/bin/run")), 0o755);
    assert_eq!(mode(d.join("out/compose.yml")), 0o644, "whatever the umask");
    assert_eq!(
        std::fs::read_to_string(d.join("out/compose.yml")).unwrap(),
        "v1"
    );

    let copy = d.join("saved/1.3.0.tar.gz");
    assert_eq!(
        pack(&d.join("out"), &copy).unwrap(),
        ["bin/run", "compose.yml"]
    );
    assert_eq!(listing(&copy).unwrap(), ["bin/run", "compose.yml"]);
    assert!(!d.join("saved/1.3.0.tar.gz.partial").exists());
    std::fs::remove_dir_all(d).unwrap();
}

fn raw(d: &Path, name: &str, build: impl FnOnce(&mut Builder<GzEncoder<File>>)) -> PathBuf {
    let path = d.join(name);
    let mut tar = Builder::new(GzEncoder::new(
        File::create(&path).unwrap(),
        flate2::Compression::default(),
    ));
    build(&mut tar);
    tar.into_inner().unwrap().finish().unwrap();
    path
}

#[test]
fn a_link_a_path_out_of_the_package_or_no_file_is_refused() {
    let d = dir("refused");
    let link = raw(&d, "link.tar.gz", |tar| {
        let mut h = Header::new_gnu();
        h.set_entry_type(EntryType::Symlink);
        h.set_size(0);
        tar.append_link(&mut h, "compose.yml", "/etc/passwd")
            .unwrap();
    });
    assert!(listing(&link).unwrap_err().contains("not a file"));
    let up = raw(&d, "up.tar.gz", |tar| {
        let mut h = Header::new_gnu();
        h.set_size(1);
        // `append_data` refuses `..`: the raw name is what a hostile tar has.
        h.as_gnu_mut().unwrap().name[..5].copy_from_slice(b"../x\0");
        h.set_cksum();
        tar.append(&h, "x".as_bytes()).unwrap();
    });
    assert!(listing(&up).unwrap_err().contains("may not have"));
    let empty = package(&d, "empty", &[]);
    assert!(listing(&empty).unwrap_err().contains("no file"));
    std::fs::write(d.join("garbage.tar.gz"), "not a package").unwrap();
    assert!(listing(&d.join("garbage.tar.gz")).is_err());
    std::fs::remove_dir_all(d).unwrap();
}

/// One pax record: `<length> <key>=<value>\n`, the length counting itself.
fn pax_record(key: &str, value: &str) -> String {
    let rest = format!(" {key}={value}\n");
    let mut len = rest.len() + 1;
    while format!("{len}").len() + rest.len() != len {
        len += 1;
    }
    format!("{len}{rest}")
}

fn append_pax(tar: &mut Builder<GzEncoder<File>>, kind: EntryType, name: &str, record: &str) {
    let mut h = Header::new_ustar();
    h.set_entry_type(kind);
    h.set_size(record.len() as u64);
    h.set_mode(0o666);
    tar.append_data(&mut h, name, record.as_bytes()).unwrap();
}

/// A package as `git archive --format=tar.gz` writes it: a pax global
/// header first (the commit), a pax extended header for a long path.
fn git_archive_like(d: &Path) -> PathBuf {
    raw(d, "git.tar.gz", |tar| {
        let commit = pax_record("comment", &"a".repeat(40));
        append_pax(tar, EntryType::XGlobalHeader, "pax_global_header", &commit);
        let long = format!("docs/{}/page.md", "n".repeat(120));
        let path = pax_record("path", &long);
        for (name, text, mode) in [
            ("compose.yml", "v1", 0o664),
            ("docs/page.md", "long", 0o664),
            ("bin/run", "#!/bin/sh", 0o775),
        ] {
            if name == "docs/page.md" {
                append_pax(tar, EntryType::XHeader, "PaxHeaders/page.md", &path);
            }
            let mut h = Header::new_ustar();
            h.set_size(text.len() as u64);
            h.set_mode(mode);
            h.set_cksum();
            tar.append_data(&mut h, name, text.as_bytes()).unwrap();
        }
    })
}

#[test]
fn a_git_archive_package_is_read_without_its_pax_headers() {
    let d = dir("git-archive");
    let p = git_archive_like(&d);
    let long = format!("docs/{}/page.md", "n".repeat(120));
    let want = ["bin/run", "compose.yml", long.as_str()];
    assert_eq!(listing(&p).unwrap(), want);
    extract(&p, &d.join("out")).unwrap();
    assert_eq!(files_under(&d.join("out")).unwrap(), want);
    assert!(!d.join("out/pax_global_header").exists());
    assert_eq!(
        std::fs::read_to_string(d.join("out").join(&long)).unwrap(),
        "long"
    );
    std::fs::remove_dir_all(d).unwrap();
}

/// A member of a generated package: its kind, a path from a small
/// alphabet (so that names collide and nest), its size.
#[derive(Debug, Clone)]
enum Kind {
    File(usize),
    Dir,
    Symlink,
    Hardlink,
    CharDevice,
    Fifo,
}

fn kind() -> impl proptest::strategy::Strategy<Value = Kind> {
    use proptest::prelude::*;
    prop_oneof![
        4 => (0usize..600).prop_map(Kind::File),
        2 => Just(Kind::Dir),
        1 => Just(Kind::Symlink),
        1 => Just(Kind::Hardlink),
        1 => Just(Kind::CharDevice),
        1 => Just(Kind::Fifo),
    ]
}

fn member_name() -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::strategy::Strategy;
    proptest::collection::vec(proptest::sample::select(vec!["a", "b", "c", "."]), 1..4)
        .prop_map(|parts| parts.join("/"))
}

fn generated(d: &Path, members: &[(String, Kind)]) -> PathBuf {
    raw(d, "gen.tar.gz", |tar| {
        for (name, kind) in members {
            let mut h = Header::new_gnu();
            h.set_mode(0o644);
            match kind {
                Kind::File(n) => {
                    h.set_size(*n as u64);
                    h.set_cksum();
                    tar.append_data(&mut h, name, vec![b'x'; *n].as_slice())
                        .unwrap();
                }
                Kind::Dir => {
                    h.set_entry_type(EntryType::Directory);
                    h.set_size(0);
                    h.set_cksum();
                    tar.append_data(&mut h, name, std::io::empty()).unwrap();
                }
                Kind::Symlink | Kind::Hardlink => {
                    h.set_entry_type(if matches!(kind, Kind::Symlink) {
                        EntryType::Symlink
                    } else {
                        EntryType::Link
                    });
                    h.set_size(0);
                    tar.append_link(&mut h, name, "a").unwrap();
                }
                Kind::CharDevice | Kind::Fifo => {
                    h.set_entry_type(if matches!(kind, Kind::Fifo) {
                        EntryType::Fifo
                    } else {
                        EntryType::Char
                    });
                    h.set_size(0);
                    h.set_cksum();
                    tar.append_data(&mut h, name, std::io::empty()).unwrap();
                }
            }
        }
    })
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]
    /// What extracts also lists, and a link or a device never extracts.
    #[test]
    fn extract_accepts_only_what_listing_accepts(
        members in proptest::collection::vec((member_name(), kind()), 0..6),
    ) {
        let d = dir("prop");
        let p = generated(&d, &members);
        let extracted = extract(&p, &d.join("out"));
        if extracted.is_ok() {
            proptest::prop_assert!(listing(&p).is_ok(), "{:?}", members);
        }
        let special = members.iter().any(|(name, k)| {
            name.split('/').any(|s| s != ".")
                && !matches!(k, Kind::File(_) | Kind::Dir)
        });
        if special {
            proptest::prop_assert!(extracted.is_err(), "{:?} extracted", members);
        }
        std::fs::remove_dir_all(d).unwrap();
    }
}

#[test]
fn a_link_or_a_device_is_not_extracted() {
    let d = dir("special");
    for kind in [Kind::Symlink, Kind::Hardlink, Kind::CharDevice, Kind::Fifo] {
        let p = generated(
            &d,
            &[
                ("compose.yml".into(), Kind::File(2)),
                ("x".into(), kind.clone()),
            ],
        );
        let out = d.join("out");
        let _ = std::fs::remove_dir_all(&out);
        let err = extract(&p, &out).unwrap_err();
        assert!(err.contains("not a file"), "{kind:?}: {err}");
        assert!(!out.join("x").exists(), "{kind:?} written");
    }
    std::fs::remove_dir_all(d).unwrap();
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]
    /// A file over the limit, or files over it together, refuse the package.
    #[test]
    fn a_package_too_big_to_unpack_is_refused(
        sizes in proptest::collection::vec(0usize..400, 1..5),
        entry in 50u64..300,
        total in 100u64..800,
    ) {
        let d = dir("big");
        let members: Vec<_> = sizes
            .iter()
            .enumerate()
            .map(|(i, n)| (format!("f{i}"), Kind::File(*n)))
            .collect();
        let p = generated(&d, &members);
        let limits = Limits { entry, total };
        let over = sizes.iter().any(|n| *n as u64 > entry)
            || sizes.iter().map(|n| *n as u64).sum::<u64>() > total;
        let got = extract_within(&p, &d.join("out"), limits);
        proptest::prop_assert_eq!(got.is_err(), over, "{:?} {:?}", sizes, got);
        if over {
            proptest::prop_assert!(got.unwrap_err().contains("too big"));
        }
        std::fs::remove_dir_all(d).unwrap();
    }
}

/// A gzip bomb: a few hundred KB that would unpack past the package limit.
#[test]
fn a_gzip_bomb_is_refused_before_it_is_written() {
    let d = dir("bomb");
    let p = raw(&d, "bomb.tar.gz", |tar| {
        let size = Limits::PACKAGE.entry + 1;
        let mut h = Header::new_gnu();
        h.set_size(size);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, "compose.yml", std::io::repeat(0).take(size))
            .unwrap();
    });
    assert!(std::fs::metadata(&p).unwrap().len() < 1 << 20);
    assert!(listing(&p).unwrap_err().contains("too big"));
    assert!(extract(&p, &d.join("out")).unwrap_err().contains("too big"));
    assert!(!d.join("out/compose.yml").exists());
    std::fs::remove_dir_all(d).unwrap();
}
