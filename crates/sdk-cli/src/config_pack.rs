//! `qsdk config pack` (decision 0024, point 3): an entity repository's
//! configuration release, built by its CI on a tag, never by AWS.
//!
//! From a clean checkout whose `HEAD` is tagged `v<version.txt>`, the files
//! git tracks under `catalog/`, the dashboards' export under
//! `superset/export/` (packed as `dashboards/`) and the seed's notes and
//! steps (`seed/README.md`, `seed/steps/*.yaml`: what `gd-config seed
//! --release` sows; anything else under `seed/` stays out) are checked (the allowlist,
//! the sizes, the secret checks), described in `configuration.yaml` and
//! written as `configuration-<version>.tar.gz`, deterministic: sorted
//! entries, a fixed time, owner 0, mode 0644, no link. `SHA256SUMS` beside
//! it names the archive. The same tag packed twice gives the same bytes.
//!
//! With `check` (pull requests), the tag and the clean tree are not asked
//! for and nothing is written: the files git tracks or would add are
//! checked as a release would carry them.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use config_model::{archive_name, hashes, sha256_hex, sums, Manifest, MANIFEST};
use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use semver::{Version, VersionReq};

/// The archive's entries' time: 2000-01-01T00:00:00Z, the same each pack.
pub const MTIME: u64 = 946_684_800;
/// The folder of the dashboards' export in the repository, packed as
/// `dashboards/`.
pub const EXPORT: &str = "superset/export/";

/// The seed's folder in the repository: only its notes and steps ship
/// ([`is_seed`]); a generator or data beside them stays out.
pub const SEED: &str = "seed";

/// `seed/README.md` or `seed/steps/<step>.yaml`.
fn is_seed(path: &str) -> bool {
    path == "seed/README.md"
        || path
            .strip_prefix("seed/steps/")
            .is_some_and(|f| !f.contains('/') && f.ends_with(".yaml"))
}

/// What to pack.
#[derive(Debug, Clone)]
pub struct Request {
    /// The entity repository's checkout.
    pub repo: PathBuf,
    /// `owner/name`; `None`: `GITHUB_REPOSITORY`, else the `origin` remote.
    pub repository: Option<String>,
    /// The platform range; `None`: the repository's `platform.txt`.
    pub platform: Option<String>,
    /// Only check (a pull request): no tag, no clean tree, nothing written.
    pub check: bool,
}

/// What was packed.
#[derive(Debug, Clone)]
pub struct Packed {
    pub manifest: Manifest,
    /// The archive's name and bytes, and its SHA-256.
    pub name: String,
    pub bytes: Vec<u8>,
    pub sha256: String,
}

/// Packs `request.repo` (or, with `check`, only checks it).
pub fn pack(request: &Request) -> Result<Packed, String> {
    let repo = &request.repo;
    let version = read_trimmed(&repo.join("version.txt"))?;
    let version = Version::parse(&version).map_err(|e| format!("version.txt {version:?}: {e}"))?;
    let tag = format!("v{version}");
    let commit = git(repo, &["rev-parse", "HEAD"])?;
    if !request.check {
        let dirty = git(repo, &["status", "--porcelain", "--untracked-files=normal"])?;
        if !dirty.is_empty() {
            return Err("the checkout has changes git does not have: pack a clean tag".into());
        }
        let tags = git(repo, &["tag", "--points-at", "HEAD"])?;
        if !tags.lines().any(|t| t == tag) {
            return Err(format!(
                "HEAD is not tagged {tag} (version.txt says {version}): pack the release's tag"
            ));
        }
    }
    let platform = match &request.platform {
        Some(range) => range.clone(),
        None => read_trimmed(&repo.join("platform.txt"))
            .map_err(|e| format!("{e} (or give --platform RANGE)"))?,
    };
    let platform =
        VersionReq::parse(&platform).map_err(|e| format!("platform range {platform:?}: {e}"))?;
    let repository = match &request.repository {
        Some(r) => r.clone(),
        None => repository_of(repo)?,
    };
    let files = collect(repo, request.check)?;
    let manifest = Manifest {
        repository,
        version: version.clone(),
        source_tag: tag,
        source_commit: commit,
        platform,
        files: hashes(&files).map_err(|e| e.to_string())?,
    };
    manifest.check().map_err(|e| e.to_string())?;
    let mut all = files;
    all.insert(MANIFEST.into(), manifest.render().into_bytes());
    let bytes = archive(&all)?;
    config_model::paths::check_package_size("the archive", bytes.len() as u64)
        .map_err(|e| e.to_string())?;
    let sha256 = sha256_hex(&bytes);
    Ok(Packed {
        name: archive_name(&version),
        manifest,
        bytes,
        sha256,
    })
}

/// Writes the archive and `SHA256SUMS` into `out`; their paths.
pub fn write(packed: &Packed, out: &Path) -> Result<(PathBuf, PathBuf), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let archive = out.join(&packed.name);
    let sums_file = out.join("SHA256SUMS");
    let put = |path: &Path, bytes: &[u8]| {
        std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
    };
    put(&archive, &packed.bytes)?;
    put(
        &sums_file,
        sums::line(&packed.name, &packed.sha256).as_bytes(),
    )?;
    Ok((archive, sums_file))
}

/// The release's files, by their path in the package: what git tracks
/// (and, with `check`, would add) under `catalog/`, the export and the
/// seed's notes and steps.
fn collect(repo: &Path, check: bool) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut list = vec!["ls-files", "-z", "--cached"];
    if check {
        list.extend(["--others", "--exclude-standard"]);
    }
    list.extend(["--", "catalog", EXPORT.trim_end_matches('/'), SEED]);
    let listed = git_raw(repo, &list)?;
    let mut files = BTreeMap::new();
    for path in listed.split('\0').filter(|p| !p.is_empty()) {
        if path.starts_with("seed/") && !is_seed(path) {
            continue;
        }
        let source = repo.join(path);
        let meta =
            std::fs::symlink_metadata(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        if !meta.file_type().is_file() {
            return Err(format!("{path}: not a regular file (a link?): refused"));
        }
        let packed = match path.strip_prefix(EXPORT) {
            Some(rest) => format!("dashboards/{rest}"),
            None => path.to_string(),
        };
        config_model::paths::classify(&packed).map_err(|e| format!("{path}: {e}"))?;
        let bytes = std::fs::read(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        files.insert(packed, bytes);
    }
    if !files.keys().any(|p| p.starts_with("catalog/datasets/")) {
        return Err("no catalog/datasets/*.yaml: nothing to release".into());
    }
    check_documents(&files)?;
    Ok(files)
}

/// `catalog/dimensions.yaml` and `catalog/governed.yaml`, if any, checked
/// as the agent checks them before applying (quality decision 0111).
fn check_documents(files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    use config_model::paths::{classify, Kind};
    let datasets: Vec<String> = files
        .keys()
        .filter_map(|p| match classify(p) {
            Ok(Kind::Mapping { dataset }) => Some(dataset),
            _ => None,
        })
        .collect();
    for (path, bytes) in files {
        let text = || String::from_utf8_lossy(bytes).into_owned();
        let why = match classify(path) {
            Ok(Kind::Dimensions) => config_model::dimensions::check(&text()),
            Ok(Kind::Governed) => config_model::governed::check(&text(), &datasets),
            _ => continue,
        };
        if !why.is_empty() {
            return Err(format!("{path}: {}", why.join("; ")));
        }
    }
    Ok(())
}

/// The deterministic `tar.gz` of `files`.
pub fn archive(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, String> {
    let gz: GzEncoder<Vec<u8>> = GzBuilder::new()
        .mtime(0)
        .operating_system(255)
        .write(Vec::new(), Compression::best());
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    for (path, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(MTIME);
        header.set_cksum();
        tar.append_data(&mut header, path, bytes.as_slice())
            .map_err(|e| format!("{path}: {e}"))?;
    }
    let mut gz = tar.into_inner().map_err(|e| e.to_string())?;
    gz.flush().map_err(|e| e.to_string())?;
    gz.finish().map_err(|e| e.to_string())
}

/// `owner/name` of the repository: `GITHUB_REPOSITORY` in CI, else the
/// `origin` remote's URL (`https://host/owner/name(.git)` or
/// `git@host:owner/name(.git)`).
fn repository_of(repo: &Path) -> Result<String, String> {
    if let Ok(r) = std::env::var("GITHUB_REPOSITORY") {
        if !r.is_empty() {
            return Ok(r);
        }
    }
    let url = git(repo, &["remote", "get-url", "origin"])
        .map_err(|e| format!("{e} (or give --repository OWNER/NAME)"))?;
    repository_from_url(&url).ok_or_else(|| format!("origin {url:?} names no owner/name"))
}

/// `owner/name` from a remote's URL.
pub fn repository_from_url(url: &str) -> Option<String> {
    let path = url
        .strip_suffix(".git")
        .unwrap_or(url)
        .trim_end_matches('/');
    let path = match path.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?.1,
        None => path.split_once(':')?.1,
    };
    let mut parts = path.rsplitn(3, '/');
    let name = parts.next()?;
    let owner = parts.next()?;
    (!owner.is_empty() && !name.is_empty()).then(|| format!("{owner}/{name}"))
}

fn read_trimmed(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    git_raw(repo, args).map(|s| s.trim().to_string())
}

fn git_raw(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("git {}: {}", args.join(" "), err.trim()));
    }
    String::from_utf8(out.stdout).map_err(|_| format!("git {}: not UTF-8", args.join(" ")))
}
