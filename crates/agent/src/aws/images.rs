//! Pulling a platform version's images by digest (decision 0003 gives
//! `pull_images` to the origin's adapter). Every image must be in the
//! origin's registry (decision 0033: the account's ECR or any OCI registry,
//! under its path), pinned by digest: third-party images are mirrored there
//! (decision 0002), so none is pulled from anywhere else. The pull itself
//! goes through a port; the real one runs `docker` with the registry's
//! credential, when there is one, in a configuration removed afterwards,
//! and puts the enrolment certificate (`mtls`) or a private CA in Docker's
//! `certs.d` for the registry's host.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use updater::engine::Offer;

use crate::source::images::PullCredential;

/// Pulls images, logged in to their registry.
pub trait ImagePuller {
    fn pull(&self, auth: &PullCredential, images: &[String]) -> Result<(), String>;
}

/// Every image of `offer` and the images the agent itself runs (`tools`:
/// the helper image, so a restore never has to pull it), once, after
/// checking each is under the registry of `auth` and pinned by digest.
pub fn pull_all(
    offer: &Offer,
    tools: &[String],
    auth: &PullCredential,
    puller: &dyn ImagePuller,
) -> Result<(), String> {
    let mut images = BTreeSet::new();
    let of_modules = offer.modules.iter().flat_map(|(module, m)| {
        m.images
            .iter()
            .map(move |(name, image)| (format!("{module}/{name}"), image))
    });
    let of_tools = tools.iter().map(|image| ("the agent".to_string(), image));
    for (whose, image) in of_modules.chain(of_tools) {
        let pinned = image
            .split_once("@sha256:")
            .is_some_and(|(_, d)| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()));
        let ours = image
            .strip_prefix(auth.registry.trim_end_matches('/'))
            .is_some_and(|rest| rest.starts_with('/'));
        if !pinned || !ours {
            return Err(format!(
                "{whose}: {image} is not pinned in the installation's registry"
            ));
        }
        images.insert(image.clone());
    }
    let images: Vec<String> = images.into_iter().collect();
    puller.pull(auth, &images)
}

/// `docker login` to the registry in a configuration of its own, then
/// `docker pull` of each image by digest; the configuration, which holds
/// the credential, is removed whatever happens.
#[derive(Debug, Clone)]
pub struct Docker {
    pub docker: PathBuf,
    /// Where the temporary configuration is made.
    pub scratch: PathBuf,
    /// Docker's per-registry TLS files (`/etc/docker/certs.d`).
    pub certs_d: PathBuf,
}

impl Default for Docker {
    fn default() -> Self {
        Self {
            docker: "docker".into(),
            scratch: std::env::temp_dir(),
            certs_d: "/etc/docker/certs.d".into(),
        }
    }
}

impl Docker {
    /// The registry's TLS files in `certs.d/<host>/`: the client
    /// certificate and key (`mtls`), its CA. Written only when they
    /// differ; the key `0600`.
    pub fn put_tls_files(&self, auth: &PullCredential) -> Result<(), String> {
        if auth.client.is_none() && auth.ca.is_none() {
            return Ok(());
        }
        let dir = self.certs_d.join(auth.host());
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let put = |from: &Path, name: &str, mode: u32| -> Result<(), String> {
            use std::os::unix::fs::PermissionsExt;
            let bytes = std::fs::read(from).map_err(|e| format!("{}: {e}", from.display()))?;
            let to = dir.join(name);
            if std::fs::read(&to).is_ok_and(|b| b == bytes) {
                return Ok(());
            }
            let tmp = dir.join(format!(".{name}.new"));
            std::fs::write(&tmp, &bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))
                .map_err(|e| format!("{}: {e}", tmp.display()))?;
            std::fs::rename(&tmp, &to).map_err(|e| format!("{}: {e}", to.display()))
        };
        if let Some((cert, key)) = &auth.client {
            put(cert, "client.cert", 0o644)?;
            put(key, "client.key", 0o600)?;
        }
        if let Some(ca) = &auth.ca {
            put(ca, "ca.crt", 0o644)?;
        }
        Ok(())
    }
}

/// A directory removed when dropped.
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl ImagePuller for Docker {
    fn pull(&self, auth: &PullCredential, images: &[String]) -> Result<(), String> {
        self.put_tls_files(auth)?;
        let dir = Scratch(make_private_dir(&self.scratch)?);
        if let Some((user, password)) = &auth.login {
            let mut login = Command::new(&self.docker)
                .arg("--config")
                .arg(&dir.0)
                .args(["login", "--username", user, "--password-stdin", auth.host()])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("could not run {}: {e}", self.docker.display()))?;
            if let Some(mut stdin) = login.stdin.take() {
                stdin
                    .write_all(password.as_bytes())
                    .map_err(|e| format!("docker login: {e}"))?;
            }
            let out = login
                .wait_with_output()
                .map_err(|e| format!("docker login: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "docker login {}: {}",
                    auth.host(),
                    said(&out.stderr)
                ));
            }
        }
        let total = images.len();
        for (n, image) in images.iter().enumerate() {
            let t = std::time::Instant::now();
            let out = Command::new(&self.docker)
                .arg("--config")
                .arg(&dir.0)
                .args(["pull", "--quiet", image])
                .output()
                .map_err(|e| format!("could not run {}: {e}", self.docker.display()))?;
            if !out.status.success() {
                return Err(format!("docker pull {image}: {}", said(&out.stderr)));
            }
            tracing::info!(
                phase = "preparing",
                image = %short_image(image),
                duration_ms = u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX),
                "image pulled"
            );
            crate::progress!(done = n + 1, total, "images {}/{total}", n + 1);
        }
        Ok(())
    }
}

/// `host/repo@sha256:0123456789ab`: the repository without the
/// registry's host, the digest's first 12 digits.
fn short_image(image: &str) -> String {
    let (name, digest) = image.split_once("@sha256:").unwrap_or((image, ""));
    let name = name.split_once('/').map_or(name, |(_, rest)| rest);
    let digest: String = digest.chars().take(12).collect();
    format!("{name}@{digest}")
}

fn said(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .trim()
        .chars()
        .take(300)
        .collect()
}

/// A new directory only its owner may read.
fn make_private_dir(under: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let dir = under.join(format!(
        "government-data-pull-{}-{nanos}",
        std::process::id()
    ));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    Ok(dir)
}

#[cfg(test)]
#[path = "images_tests.rs"]
mod tests;
