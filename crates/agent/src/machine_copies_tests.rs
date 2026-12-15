use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rand_core::RngCore;

use super::*;
use crate::paths::Paths;

/// A temporary installation root with the core's machine directory,
/// removed when dropped.
struct Root(PathBuf);

impl Root {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "qs-machine-copies-{name}-{}-{}",
            std::process::id(),
            rand_core::OsRng.next_u32()
        ));
        let root = Self(dir);
        std::fs::create_dir_all(root.source()).unwrap();
        root.renew("ca", "first");
        root
    }
    fn copies(&self) -> MachineCopies {
        MachineCopies::new(&Paths::under(&self.0))
    }
    fn source(&self) -> PathBuf {
        self.0.join("opt/government-data/core/machine")
    }
    /// The core's `node` renewing: new files in the source.
    fn renew(&self, ca: &str, pem: &str) {
        std::fs::write(self.source().join("ca.crt"), ca).unwrap();
        std::fs::write(self.source().join("machine.pem"), pem).unwrap();
    }
    fn me(&self) -> u32 {
        std::fs::metadata(&self.0).unwrap().uid()
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        // The copies' folders are 0500: opened again to be removed.
        let opt = self.0.join("opt/government-data");
        if let Ok(entries) = std::fs::read_dir(&opt) {
            for e in entries.flatten() {
                let _ = std::fs::set_permissions(
                    e.path().join(DIR),
                    std::fs::Permissions::from_mode(0o700),
                );
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o7777
}

fn names(dir: &Path) -> Vec<String> {
    let mut n: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    n.sort();
    n
}

#[test]
fn a_copy_is_the_two_files_owned_by_the_uid_in_a_folder_0500() {
    let root = Root::new("copy");
    let c = root.copies();
    let uid = root.me();
    assert!(c.copy(&root.source(), "engine-trino", uid).unwrap());
    let dir = c.dir("engine-trino");
    assert!(dir.ends_with("opt/government-data/engine-trino/machine"));
    assert_eq!(mode(&dir), 0o500);
    assert_eq!(names(&dir), ["ca.crt", "machine.pem"]);
    assert_eq!(mode(&dir.join("ca.crt")), 0o444);
    assert_eq!(mode(&dir.join("machine.pem")), 0o400);
    for f in ["ca.crt", "machine.pem"] {
        assert_eq!(std::fs::metadata(dir.join(f)).unwrap().uid(), uid);
    }
    assert_eq!(std::fs::read(dir.join("machine.pem")).unwrap(), b"first");
    // The same bytes are not written again.
    assert!(!c.copy(&root.source(), "engine-trino", uid).unwrap());
}

#[test]
fn a_renewed_certificate_reaches_every_copy_and_nothing_else() {
    let root = Root::new("sync");
    let c = root.copies();
    let uid = root.me();
    c.copy(&root.source(), "engine-trino", uid).unwrap();
    c.copy(&root.source(), "orchestrator", uid).unwrap();
    // A module without a copy gets none.
    std::fs::create_dir_all(root.0.join("opt/government-data/docs")).unwrap();
    assert_eq!(c.sync(&root.source()), (vec![], vec![]));
    root.renew("ca", "second");
    let (written, failed) = c.sync(&root.source());
    assert_eq!(written, ["engine-trino", "orchestrator"]);
    assert!(failed.is_empty());
    for m in ["engine-trino", "orchestrator"] {
        let pem = c.dir(m).join("machine.pem");
        assert_eq!(std::fs::read(&pem).unwrap(), b"second");
        assert_eq!(mode(&pem), 0o400);
        assert_eq!(mode(&c.dir(m)), 0o500);
        assert_eq!(names(&c.dir(m)), ["ca.crt", "machine.pem"]);
    }
    assert!(!root.0.join("opt/government-data/docs/machine").exists());
    assert_eq!(names(&root.source()), ["ca.crt", "machine.pem"]);
}

#[test]
fn a_changed_mode_is_set_again_and_a_missing_source_fails_with_its_path() {
    let root = Root::new("mode");
    let c = root.copies();
    let uid = root.me();
    c.copy(&root.source(), "bi", uid).unwrap();
    let dir = c.dir("bi");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(dir.join("ca.crt"), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(c.copy(&root.source(), "bi", uid).unwrap());
    assert_eq!(mode(&dir.join("ca.crt")), 0o444);
    std::fs::remove_file(root.source().join("machine.pem")).unwrap();
    let err = c.copy(&root.source(), "bi", uid).unwrap_err();
    assert!(err.contains("core/machine/machine.pem (read)"), "{err}");
    // The copy in use is kept, and nothing is left aside.
    assert_eq!(names(&dir), ["ca.crt", "machine.pem"]);
    let (written, failed) = c.sync(&root.source());
    assert!(written.is_empty());
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].0, "bi");
}

#[test]
fn the_core_s_own_folder_is_never_a_copy() {
    let root = Root::new("core");
    let c = root.copies();
    let err = c.copy(&root.source(), "core", root.me()).unwrap_err();
    assert!(err.contains("the source itself"));
}

#[test]
fn another_user_s_copy_is_refused_unless_root() {
    let root = Root::new("owner");
    let me = root.me();
    if me == 0 {
        return;
    }
    let err = root
        .copies()
        .copy(&root.source(), "bi", me + 1)
        .unwrap_err();
    assert!(err.contains("set its owner"), "{err}");
}

#[test]
fn the_revoked_certificates_lists_are_copied_once_the_source_has_them_and_kept() {
    let root = Root::new("revoked");
    let c = root.copies();
    let uid = root.me();
    c.copy(&root.source(), "observability", uid).unwrap();
    let dir = c.dir("observability");
    assert_eq!(names(&dir), ["ca.crt", "machine.pem"], "none yet");
    std::fs::write(root.source().join("revoked-serials"), "# list\nab12\n").unwrap();
    std::fs::write(
        root.source().join("revoked-before"),
        "# moments\nupdater updater 10\n",
    )
    .unwrap();
    let (written, _) = c.sync(&root.source());
    assert_eq!(written, ["observability"]);
    assert_eq!(
        names(&dir),
        ["ca.crt", "machine.pem", "revoked-before", "revoked-serials"]
    );
    for f in ["revoked-serials", "revoked-before"] {
        assert_eq!(mode(&dir.join(f)), 0o444);
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("revoked-before")).unwrap(),
        "# moments\nupdater updater 10\n"
    );
    // Gone from the source: the copy keeps what it had.
    std::fs::remove_file(root.source().join("revoked-before")).unwrap();
    assert_eq!(c.sync(&root.source()), (vec![], vec![]));
    assert!(dir.join("revoked-before").is_file());
}
