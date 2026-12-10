//! `qsdk push-images` (decision 0033): local images pushed to a generic OCI
//! registry under its path, each answered pinned by the digest the
//! registry gave, as a platform version's file names its images. ECR is
//! pushed to as before (CI, `tools/mirror-image.sh`); this is for any other
//! registry. A login (QSDK_REGISTRY_USER and QSDK_REGISTRY_PASSWORD) goes
//! to Docker on standard input, in a configuration removed afterwards.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Runs `docker`.
pub trait Docker {
    /// `docker [--config DIR] ARGS`, `stdin` written to it; its standard
    /// output, or why it failed.
    fn run(
        &self,
        config: Option<&Path>,
        args: &[&str],
        stdin: Option<&str>,
    ) -> Result<String, String>;
}

/// The Docker CLI.
#[derive(Debug, Clone)]
pub struct DockerCli {
    pub program: PathBuf,
}

impl Default for DockerCli {
    fn default() -> Self {
        Self {
            program: "docker".into(),
        }
    }
}

impl Docker for DockerCli {
    fn run(
        &self,
        config: Option<&Path>,
        args: &[&str],
        stdin: Option<&str>,
    ) -> Result<String, String> {
        let mut c = Command::new(&self.program);
        if let Some(dir) = config {
            c.arg("--config").arg(dir);
        }
        let mut child = c
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not run {}: {e}", self.program.display()))?;
        if let (Some(text), Some(mut input)) = (stdin, child.stdin.take()) {
            input
                .write_all(text.as_bytes())
                .map_err(|e| format!("docker {}: {e}", args[0]))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("docker {}: {e}", args[0]))?;
        if !out.status.success() {
            let said: String = String::from_utf8_lossy(&out.stderr)
                .trim()
                .chars()
                .take(300)
                .collect();
            return Err(format!("docker {}: {said}", args[0]));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// `image`'s repository without its registry, and its tag (`latest` when
/// none): `qd-dev/core-api:1` → (`qd-dev/core-api`, `1`).
pub fn repository_and_tag(image: &str) -> Result<(String, String), String> {
    let name = image.split('@').next().unwrap_or(image);
    let (name, tag) = match name.rsplit_once(':') {
        Some((n, t)) if !t.contains('/') => (n, t),
        _ => (name, "latest"),
    };
    let repo = match name.split_once('/') {
        Some((first, rest)) if first.contains(['.', ':']) || first == "localhost" => rest,
        _ => name,
    };
    let ok = !repo.is_empty()
        && repo.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-' | '/')
        });
    if !ok {
        return Err(format!("{image:?}: not an image name to push"));
    }
    Ok((repo.into(), tag.into()))
}

/// The digest `docker push` reported (its last `digest: sha256:…`).
fn pushed_digest(output: &str) -> Option<String> {
    output.lines().rev().find_map(|l| {
        let at = l.find("digest: sha256:")?;
        let digest: String = l[at + 8..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == ':')
            .collect();
        (digest.len() == 71).then_some(digest)
    })
}

/// Push each of `images` to `registry` (`host[:port][/path]`), logged in
/// with `login` when given; each local image and its pinned reference. A
/// plain-HTTP registry must be one Docker's daemon allows
/// (`insecure-registries`; `localhost` is by default).
pub fn push(
    docker: &dyn Docker,
    registry: &str,
    login: Option<(String, String)>,
    images: &[String],
) -> Result<Vec<(String, String)>, String> {
    let registry = registry.trim_end_matches('/');
    let host = registry.split('/').next().unwrap_or(registry);
    let dir = scratch()?;
    let config = Some(dir.0.as_path());
    if let Some((user, password)) = &login {
        docker.run(
            config,
            &["login", "--username", user, "--password-stdin", host],
            Some(password),
        )?;
    }
    let mut out = Vec::new();
    for image in images {
        let (repo, tag) = repository_and_tag(image)?;
        let target = format!("{registry}/{repo}:{tag}");
        docker.run(config, &["tag", image, &target], None)?;
        let said = docker.run(config, &["push", &target], None)?;
        let digest = pushed_digest(&said)
            .ok_or_else(|| format!("docker push {target}: no digest in its answer"))?;
        out.push((image.clone(), format!("{registry}/{repo}@{digest}")));
    }
    Ok(out)
}

/// A private directory removed when dropped: Docker's configuration, which
/// may hold the login.
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch() -> Result<Scratch, String> {
    use std::os::unix::fs::DirBuilderExt;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let dir = std::env::temp_dir().join(format!("qsdk-push-{}-{nanos}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    Ok(Scratch(dir))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    struct Fake(RefCell<Vec<String>>);
    impl Docker for Fake {
        fn run(
            &self,
            _: Option<&Path>,
            args: &[&str],
            stdin: Option<&str>,
        ) -> Result<String, String> {
            self.0
                .borrow_mut()
                .push(format!("{} stdin={}", args.join(" "), stdin.is_some()));
            Ok(if args[0] == "push" {
                format!("1.0: digest: sha256:{} size: 1234\n", "a".repeat(64))
            } else {
                String::new()
            })
        }
    }

    #[test]
    fn images_are_tagged_under_the_registry_s_path_and_pinned() {
        let fake = Fake::default();
        let done = push(
            &fake,
            "registry.example:5000/qd/",
            Some(("u".into(), "p".into())),
            &[
                "qd-dev/core-api:20261210".into(),
                "docker.io/library/busybox:1.37".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            done[0].1,
            format!(
                "registry.example:5000/qd/qd-dev/core-api@sha256:{}",
                "a".repeat(64)
            )
        );
        assert!(done[1]
            .1
            .starts_with("registry.example:5000/qd/library/busybox@sha256:"));
        let calls = fake.0.borrow();
        assert_eq!(
            calls[0],
            "login --username u --password-stdin registry.example:5000 stdin=true"
        );
        assert!(
            calls.iter().all(|c| !c.contains(" p ")),
            "no password as an argument"
        );
        assert_eq!(calls[1], "tag qd-dev/core-api:20261210 registry.example:5000/qd/qd-dev/core-api:20261210 stdin=false");
        assert!(repository_and_tag("Bad Name").is_err());
        assert_eq!(
            repository_and_tag("localhost:5000/x/y").unwrap(),
            ("x/y".into(), "latest".into())
        );
    }
}
