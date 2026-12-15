//! A module's package (decision 0003: one per module): downloaded from the
//! release bucket and kept only when its SHA-256 is the one the signed index
//! names. Downloading again a package already kept and whole reads nothing.

use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use updater::engine::OfferedPackage;

use crate::source::store::OriginStore;

/// Where a module's package at `version` is kept under `dir`
/// (`/var/lib/government-data/updater/packages`).
pub fn package_path(dir: &Path, module: &str, version: &str) -> Result<PathBuf, String> {
    let safe = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
    };
    if !safe(module) || !safe(version) {
        return Err(format!("{module:?} at {version:?} cannot name a file"));
    }
    Ok(dir.join(module).join(format!("{version}.tar.gz")))
}

/// Download `package` of a platform `version` into `dir`, check its SHA-256
/// and leave it whole (a temporary file renamed); a package that does not
/// match is not kept.
pub fn download(
    bucket: &dyn OriginStore,
    package: &OfferedPackage,
    version: &str,
    dir: &Path,
) -> Result<PathBuf, String> {
    let path = package_path(dir, &package.module, version)?;
    if std::fs::read(&path).is_ok_and(|kept| sha256(&kept) == package.sha256) {
        return Ok(path);
    }
    let bytes = bucket
        .get(&package.key)
        .map_err(|e| format!("{}: {e}", package.key))?;
    let got = sha256(&bytes);
    if got != package.sha256 {
        return Err(format!(
            "{}: the SHA-256 is {got}, the index says {}",
            package.key, package.sha256
        ));
    }
    let temporary = path.with_extension("gz.tmp");
    let write = || -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = std::fs::File::create(&temporary)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::rename(&temporary, &path)
    };
    write().map_err(|e| format!("could not keep {}: {e}", path.display()))?;
    Ok(path)
}

/// Download the release's agent binary into `dir`, named by its SHA-256,
/// check it and leave it whole (0700: it is run); one already kept and
/// whole is not downloaded again (gap 6).
pub fn download_agent(
    bucket: &dyn OriginStore,
    agent: &updater::engine::OfferedAgent,
    dir: &Path,
) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    if agent.sha256.len() != 64 || !agent.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("the agent's SHA-256 {:?} is not one", agent.sha256));
    }
    let path = dir.join(&agent.sha256);
    if std::fs::read(&path).is_ok_and(|kept| sha256(&kept) == agent.sha256) {
        return Ok(path);
    }
    let bytes = bucket
        .get(&agent.key)
        .map_err(|e| format!("{}: {e}", agent.key))?;
    let got = sha256(&bytes);
    if got != agent.sha256 {
        return Err(format!(
            "{}: the SHA-256 is {got}, the index says {}",
            agent.key, agent.sha256
        ));
    }
    let temporary = path.with_extension("tmp");
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut f = std::fs::File::create(&temporary)?;
        f.write_all(&bytes)?;
        f.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        f.sync_all()?;
        std::fs::rename(&temporary, &path)
    };
    write().map_err(|e| format!("could not keep {}: {e}", path.display()))?;
    Ok(path)
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_client::fake::{bucket, FakeAws};

    fn package(body: &[u8]) -> OfferedPackage {
        OfferedPackage {
            module: "orchestrator".into(),
            key: "packages/orchestrator/1.4.0.tar.gz".into(),
            sha256: sha256(body),
            provides: Vec::new(),
            requires: Vec::new(),
        }
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("agent-packages-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_package_is_kept_when_its_sha256_matches_and_not_read_twice() {
        let d = dir("ok");
        let aws = FakeAws::default();
        aws.answer("GET /packages/orchestrator/1.4.0.tar.gz", 200, b"package");
        let p = package(b"package");
        let path = download(&bucket(&aws), &p, "1.4.0", &d).unwrap();
        assert_eq!(path, d.join("orchestrator/1.4.0.tar.gz"));
        assert_eq!(std::fs::read(&path).unwrap(), b"package");
        // Again: already whole, nothing is asked.
        download(&bucket(&aws), &p, "1.4.0", &d).unwrap();
        assert_eq!(aws.sent.borrow().len(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_release_s_agent_is_kept_by_its_sha256_when_it_matches() {
        let d = dir("agent");
        let aws = FakeAws::default();
        let sha = sha256(b"binary");
        aws.answer(&format!("GET /agents/x86_64/{sha}"), 200, b"binary");
        let a = updater::engine::OfferedAgent {
            version: "0.26.0".into(),
            key: format!("agents/x86_64/{sha}"),
            sha256: sha.clone(),
        };
        let path = download_agent(&bucket(&aws), &a, &d).unwrap();
        assert_eq!(path, d.join(&sha));
        download_agent(&bucket(&aws), &a, &d).unwrap();
        assert_eq!(aws.sent.borrow().len(), 1, "kept, not read twice");
        let wrong = updater::engine::OfferedAgent {
            sha256: "0".repeat(64),
            ..a
        };
        let err = download_agent(&bucket(&aws), &wrong, &d).unwrap_err();
        assert!(err.contains("the SHA-256 is"), "{err}");
        assert!(!d.join("0".repeat(64)).exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_package_that_does_not_match_is_not_kept() {
        let d = dir("bad");
        let aws = FakeAws::default();
        aws.answer("GET /packages/orchestrator/1.4.0.tar.gz", 200, b"changed");
        let err = download(&bucket(&aws), &package(b"package"), "1.4.0", &d).unwrap_err();
        assert!(err.contains("the SHA-256 is"), "{err}");
        assert!(!d.join("orchestrator/1.4.0.tar.gz").exists());
        // A damaged copy left on disk is downloaded again.
        std::fs::create_dir_all(d.join("orchestrator")).unwrap();
        std::fs::write(d.join("orchestrator/1.4.0.tar.gz"), b"half").unwrap();
        aws.answers.borrow_mut()[0].1.body = b"package".to_vec();
        download(&bucket(&aws), &package(b"package"), "1.4.0", &d).unwrap();
        assert_eq!(
            std::fs::read(d.join("orchestrator/1.4.0.tar.gz")).unwrap(),
            b"package"
        );
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_denied_package_or_a_name_that_is_not_a_file_fails() {
        let d = dir("denied");
        let aws = FakeAws::default();
        aws.answer("GET /packages/orchestrator/1.4.0.tar.gz", 403, b"");
        let err = download(&bucket(&aws), &package(b"x"), "1.4.0", &d).unwrap_err();
        assert!(err.contains("denied"), "{err}");
        assert!(package_path(&d, "../etc", "1.0.0").is_err());
        assert!(package_path(&d, "m", "../1").is_err());
    }
}
