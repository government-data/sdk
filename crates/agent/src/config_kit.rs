//! The config kit's image (`tools/config-kit`, `gd-config`), which `qd
//! config seed` runs on the master: the agent's own tool, as the helper
//! image is ([`crate::config::HELPER_DIGEST`]), in the origin's registry
//! under the release's project (`<project>/tools/config-kit`, Terraform's
//! `tool_images`), pinned by digest here. The image is built reproducibly
//! from this commit's `tools/config-kit` (`tools/config-kit/image.sh
//! digest` prints it; CI checks it equals [`CONFIG_KIT_DIGEST`]) and pushed
//! by a person with `image.sh push`; it is pulled the first time `qd
//! config seed` runs, never by an update, so an update never depends on
//! it.

use crate::config::{check_pinned, images_prefix, Config};

/// The image's repository under the release's project.
pub const CONFIG_KIT_REPOSITORY: &str = "tools/config-kit";

/// The image's digest: `tools/config-kit/image.sh digest` of this commit.
pub const CONFIG_KIT_DIGEST: &str =
    "sha256:96a8b94195a39e7db3c7e69bf1e19d5a9b193b3645389aed5b3ce83b9b07cc6c";

/// Names another image (development: a local build, pinned by digest).
pub const IMAGE_VARIABLE: &str = "QD_CONFIG_KIT_IMAGE";

/// The config kit's image for this installation: [`IMAGE_VARIABLE`] when
/// set, otherwise the origin registry's, pinned by [`CONFIG_KIT_DIGEST`].
pub fn image(config: &Config) -> Result<String, String> {
    if let Some(given) = std::env::var(IMAGE_VARIABLE)
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        check_pinned(&given).map_err(|why| format!("{IMAGE_VARIABLE} {given:?}: {why}"))?;
        return Ok(given);
    }
    let dev = aws_client::dev::DevEndpoint::from_env().ok().flatten();
    Ok(format!(
        "{}/{CONFIG_KIT_REPOSITORY}@{CONFIG_KIT_DIGEST}",
        images_prefix(&config.origin, dev.as_ref())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_digest_is_a_sha256() {
        let hex = CONFIG_KIT_DIGEST.strip_prefix("sha256:").unwrap();
        assert_eq!(hex.len(), 64);
        assert!(hex
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    }
}
