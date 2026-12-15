//! The agent's settings: `/etc/government-data/agent.toml` (decision 0003).
//!
//! ```toml
//! installation = "inst-0001"   # the enrolment certificate's CN
//! channel = "stable"           # or "patch"
//! # optional: the image that empties a module's volume before a restore;
//! # default: busybox mirrored in the origin's registry
//! # (`<registry>/tools/busybox@sha256:...`; at ECR under the release's
//! # project, the role's name without `-installation`)
//! helper_image = "registry.example:5000/government-data/tools/busybox@sha256:..."
//!
//! [origin]                     # the release origin (decision 0033)
//! url = "s3://bucket/prefix"   # or "https://host[:port]/path"
//! auth = "roles-anywhere"      # s3: roles-anywhere | access-key | none;
//!                              # https: mtls | none
//! registry = "host[:port][/path]"   # optional with roles-anywhere: the
//!                              # role's account's ECR in the region
//! registry_auth = "basic"      # optional: ecr | basic | mtls | none
//! registry_username = "puller" # basic only; its password in
//!                              # /etc/government-data/origin/registry-password
//! region = "us-east-1"         # s3
//! endpoint = "https://s3.example:9000"   # optional: S3-compatible, path style
//! ca_file = "/etc/government-data/origin/ca.pem"   # optional: a private CA the
//!                              # store's and the registry's TLS is checked with
//! signing_helper = "/usr/local/bin/aws_signing_helper"   # optional
//!
//! [origin.roles_anywhere]      # auth = "roles-anywhere" only
//! trust_anchor_arn = "arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/..."
//! profile_arn = "arn:aws:rolesanywhere:us-east-1:123456789012:profile/..."
//! role_arn = "arn:aws:iam::123456789012:role/government-data-installation"
//!
//! [api]                        # optional: government-data's `updater/v1`
//! url = "https://government-data.internal/api"   # its `internal` entry point, 443 by name
//! connect = "127.0.0.1:443"   # optional: where to connect; the URL's host
//!                              # stays the TLS name and the Host header
//! ```
//!
//! A file of decision 0003 names the origin as `[aws]` (region, bucket,
//! the three ARNs, `signing_helper`): it is read as the `[origin]` it means
//! (`s3://bucket`, roles-anywhere, the account's ECR) and stays as it is
//! until a move or `qd origin set` rewrites it in the new form.
//!
//! It holds no secret: the credentials come from the enrolment certificate,
//! whose key lives beside it ([`crate::paths::Paths`]), or from the 0600
//! files of `/etc/government-data/origin/` (an S3 access key, a registry's
//! password).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use index_model::Channel;
use serde::Deserialize;

/// Where `aws_signing_helper` is looked for when the file does not say.
pub const SIGNING_HELPER: &str = "/usr/local/bin/aws_signing_helper";

/// The helper image's repository under the release's project, when the
/// file does not name one (Terraform's `tool_images`:
/// `<project>/tools/busybox`).
pub const HELPER_REPOSITORY: &str = "tools/busybox";
/// The release's project when the role's name does not say it
/// (Terraform's `project` default).
pub const DEFAULT_PROJECT: &str = "government-data";
/// The helper image's digest: busybox 1.37.0's index, mirrored as it is
/// (`tools/mirror-image.sh`).
pub const HELPER_DIGEST: &str =
    "sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec";

/// The settings, as the agent uses them: the origin always in its generic
/// form ([`OriginSettings`]), whichever form the file wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The installation's id: its enrolment certificate's CN, and the
    /// prefix it reports under (`reports/<id>/`).
    pub installation: String,
    pub channel: Channel,
    /// The image the agent runs to empty a module's volume before its
    /// backup is restored (`<repo>@sha256:<digest>`); see
    /// [`Config::helper_image`].
    pub helper_image: Option<String>,
    /// The release origin (decision 0033).
    pub origin: OriginSettings,
    /// The file named it as `[aws]` (decision 0003): kept so until a move
    /// or `qd origin set` rewrites it.
    pub legacy_aws: bool,
    /// government-data's `updater/v1`; without it the agent tells the API
    /// nothing (commands such as `check` do not need it).
    pub api: Option<ApiSettings>,
}

/// The file as written: `[origin]`, or `[aws]` of decision 0003.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    installation: String,
    channel: Channel,
    #[serde(default)]
    helper_image: Option<String>,
    #[serde(default)]
    aws: Option<Aws>,
    #[serde(default)]
    origin: Option<OriginSettings>,
    #[serde(default)]
    api: Option<ApiSettings>,
}

/// Where government-data serves `updater/v1`: its `internal` entry point, with
/// mTLS (the certificates are at [`crate::paths::Paths`]).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiSettings {
    /// `https://host[:port][/path]`: the entry point and the path the API
    /// is served under (`/api` behind Traefik).
    pub url: String,
    /// Where to connect instead of resolving the URL's host (an IP address
    /// and a port): the host's own Traefik for `INTERNAL_DOMAIN`.
    #[serde(default)]
    pub connect: Option<SocketAddr>,
}

/// The AWS side (decision 0001), as Terraform outputs it: `[aws]` of a
/// file of decision 0003, read as an [`OriginSettings`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Aws {
    pub region: String,
    /// The release bucket.
    pub bucket: String,
    pub trust_anchor_arn: String,
    pub profile_arn: String,
    pub role_arn: String,
    #[serde(default = "signing_helper")]
    pub signing_helper: PathBuf,
}

fn signing_helper() -> PathBuf {
    SIGNING_HELPER.into()
}

/// `[origin]` (decision 0033): an [`index_model::ReleaseOrigin`] and what
/// only this server needs to reach it (the signing helper, a private CA).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OriginSettings {
    pub url: String,
    pub auth: String,
    #[serde(default)]
    pub registry: String,
    #[serde(default)]
    pub registry_auth: String,
    #[serde(default)]
    pub registry_username: String,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub roles_anywhere: Option<RolesAnywhereSettings>,
    /// A PEM file of the CA(s) the store's and the registry's TLS is
    /// checked with, besides the system's.
    #[serde(default)]
    pub ca_file: Option<PathBuf>,
    #[serde(default = "signing_helper")]
    pub signing_helper: PathBuf,
}

/// `[origin.roles_anywhere]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RolesAnywhereSettings {
    pub trust_anchor_arn: String,
    pub profile_arn: String,
    pub role_arn: String,
}

impl Aws {
    /// The `[origin]` this `[aws]` means: `s3://bucket`, roles-anywhere,
    /// the role's account's ECR.
    pub fn origin(&self) -> OriginSettings {
        OriginSettings {
            url: format!("s3://{}", self.bucket),
            auth: index_model::AUTH_ROLES_ANYWHERE.into(),
            registry: String::new(),
            registry_auth: String::new(),
            registry_username: String::new(),
            region: Some(self.region.clone()),
            endpoint: None,
            roles_anywhere: Some(RolesAnywhereSettings {
                trust_anchor_arn: self.trust_anchor_arn.clone(),
                profile_arn: self.profile_arn.clone(),
                role_arn: self.role_arn.clone(),
            }),
            ca_file: None,
            signing_helper: self.signing_helper.clone(),
        }
    }
}

impl OriginSettings {
    /// The origin these settings name, with the pinned `index_key`.
    pub fn release_origin(&self, index_key: Option<String>) -> index_model::ReleaseOrigin {
        index_model::ReleaseOrigin {
            url: self.url.clone(),
            auth: self.auth.clone(),
            registry: self.registry.clone(),
            registry_auth: self.registry_auth.clone(),
            registry_username: self.registry_username.clone(),
            region: self.region.clone(),
            endpoint: self.endpoint.clone(),
            roles_anywhere: self
                .roles_anywhere
                .as_ref()
                .map(|r| index_model::RolesAnywhere {
                    trust_anchor_arn: r.trust_anchor_arn.clone(),
                    profile_arn: r.profile_arn.clone(),
                    role_arn: r.role_arn.clone(),
                }),
            index_key,
            at: String::new(),
            note: String::new(),
        }
    }

    /// The settings of `origin`, this server's own (`ca_file`,
    /// `signing_helper`) kept from `local`.
    pub fn of_release_origin(origin: &index_model::ReleaseOrigin, local: &OriginSettings) -> Self {
        Self {
            url: origin.url.clone(),
            auth: origin.auth.clone(),
            registry: origin.registry.clone(),
            registry_auth: origin.registry_auth.clone(),
            registry_username: origin.registry_username.clone(),
            region: origin.region.clone(),
            endpoint: origin.endpoint.clone(),
            roles_anywhere: origin
                .roles_anywhere
                .as_ref()
                .map(|r| RolesAnywhereSettings {
                    trust_anchor_arn: r.trust_anchor_arn.clone(),
                    profile_arn: r.profile_arn.clone(),
                    role_arn: r.role_arn.clone(),
                }),
            ca_file: local.ca_file.clone(),
            signing_helper: local.signing_helper.clone(),
        }
    }

    /// The `[origin]` table (and `[origin.roles_anywhere]`) as agent.toml
    /// writes it. Every value is checked first: no quote, backslash or
    /// newline.
    pub fn toml(&self) -> Result<String, String> {
        let mut out = String::from("[origin]\n");
        let mut line = |k: &str, v: &str| -> Result<(), String> {
            if v.contains(['"', '\\', '\n', '\r']) {
                return Err(format!(
                    "origin.{k} holds a character agent.toml cannot keep"
                ));
            }
            out.push_str(&format!("{k} = \"{v}\"\n"));
            Ok(())
        };
        line("url", &self.url)?;
        line("auth", &self.auth)?;
        for (k, v) in [
            ("registry", &self.registry),
            ("registry_auth", &self.registry_auth),
            ("registry_username", &self.registry_username),
        ] {
            if !v.is_empty() {
                line(k, v)?;
            }
        }
        if let Some(r) = &self.region {
            line("region", r)?;
        }
        if let Some(e) = &self.endpoint {
            line("endpoint", e)?;
        }
        if let Some(c) = &self.ca_file {
            line("ca_file", &c.to_string_lossy())?;
        }
        if self.signing_helper != Path::new(SIGNING_HELPER) {
            line("signing_helper", &self.signing_helper.to_string_lossy())?;
        }
        if let Some(ra) = &self.roles_anywhere {
            out.push_str("\n[origin.roles_anywhere]\n");
            for (k, v) in [
                ("trust_anchor_arn", &ra.trust_anchor_arn),
                ("profile_arn", &ra.profile_arn),
                ("role_arn", &ra.role_arn),
            ] {
                if v.contains(['"', '\\', '\n', '\r']) {
                    return Err(format!(
                        "origin.roles_anywhere.{k} holds a character agent.toml cannot keep"
                    ));
                }
                out.push_str(&format!("{k} = \"{v}\"\n"));
            }
        }
        Ok(out)
    }

    /// Whether the registry is the role's account's ECR (not named).
    pub fn ecr_implied(&self) -> bool {
        self.registry.is_empty() && self.auth == index_model::AUTH_ROLES_ANYWHERE
    }
}

impl Config {
    /// Read and check the file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("could not read {}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Parse and check a file's text.
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
        let (origin, legacy_aws) = match (file.aws, file.origin) {
            (Some(aws), None) => (aws.origin(), true),
            (None, Some(origin)) => (origin, false),
            (Some(_), Some(_)) => {
                return Err("both [aws] and [origin]: the release origin is one of them".into())
            }
            (None, None) => return Err("missing [origin] (the release origin)".into()),
        };
        let config = Self {
            installation: file.installation,
            channel: file.channel,
            helper_image: file.helper_image,
            origin,
            legacy_aws,
            api: file.api,
        };
        config.check()?;
        Ok(config)
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        check_installation(&self.installation)?;
        // `[aws]` is checked by its own rules, as before decision 0033.
        if self.legacy_aws {
            let o = &self.origin;
            let ra = o.roles_anywhere.clone().ok_or("aws: no ARNs")?;
            check_aws(&Aws {
                region: o.region.clone().unwrap_or_default(),
                bucket: o.url.strip_prefix("s3://").unwrap_or(&o.url).to_string(),
                trust_anchor_arn: ra.trust_anchor_arn,
                profile_arn: ra.profile_arn,
                role_arn: ra.role_arn,
                signing_helper: o.signing_helper.clone(),
            })?;
        } else {
            self.origin
                .release_origin(None)
                .validate()
                .map_err(|e| format!("origin: {e}"))?;
        }
        if let Some(image) = &self.helper_image {
            check_pinned(image).map_err(|why| format!("helper_image {image:?}: {why}"))?;
        }
        if let Some(api) = &self.api {
            let rest = api.url.strip_prefix("https://").unwrap_or_default();
            let host = rest.split('/').next().unwrap_or_default();
            let bad = |c: char| c.is_whitespace() || matches!(c, '?' | '#' | '@' | '\\');
            if host.is_empty() || rest.contains(bad) {
                return Err(format!(
                    "api.url {:?} is not https://host[:port][/path]",
                    api.url
                ));
            }
        }
        Ok(())
    }
}

/// `[aws]`'s values, named as that table names them.
fn check_aws(aws: &Aws) -> Result<(), String> {
    if aws.region.is_empty()
        || !aws
            .region
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(format!("aws.region {:?} is not a region", aws.region));
    }
    let bucket_char =
        |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.';
    if aws.bucket.len() < 3 || !aws.bucket.chars().all(bucket_char) {
        return Err(format!("aws.bucket {:?} is not a bucket name", aws.bucket));
    }
    for (name, arn, service) in [
        (
            "aws.trust_anchor_arn",
            &aws.trust_anchor_arn,
            "rolesanywhere",
        ),
        ("aws.profile_arn", &aws.profile_arn, "rolesanywhere"),
        ("aws.role_arn", &aws.role_arn, "iam"),
    ] {
        if !arn.starts_with(&format!("arn:aws:{service}:")) {
            return Err(format!("{name} is not an {service} ARN"));
        }
    }
    Ok(())
}

impl Config {
    /// The helper image: the file's, or busybox mirrored in the origin's
    /// registry, pinned by [`HELPER_DIGEST`]: `<registry>/tools/busybox`,
    /// at the account's ECR (the emulator's in the development mode,
    /// decision 0023) under the release's project ([`Config::project`]).
    pub fn helper_image(&self) -> String {
        self.helper_image_in(
            aws_client::dev::DevEndpoint::from_env()
                .ok()
                .flatten()
                .as_ref(),
        )
    }

    /// [`Config::helper_image`] with the development endpoint given.
    pub fn helper_image_in(&self, dev: Option<&aws_client::dev::DevEndpoint>) -> String {
        if let Some(image) = &self.helper_image {
            return image.clone();
        }
        format!(
            "{}/{HELPER_REPOSITORY}@{HELPER_DIGEST}",
            images_prefix(&self.origin, dev)
        )
    }

    /// The release's project, Terraform's `project`: the prefix of its
    /// bucket, its ECR repositories and its roles. The installation's role
    /// is `<project>-installation` (`infra/aws/installations.tf`), so a
    /// release of another prefix (the load test's `qd-loadtest`) pulls its
    /// own `qd-loadtest/tools/busybox`; [`DEFAULT_PROJECT`] when the role
    /// is named otherwise or there is none.
    pub fn project(&self) -> &str {
        project_of(&self.origin)
    }
}

/// The project of an origin's Roles Anywhere role (see [`Config::project`]).
pub fn project_of(origin: &OriginSettings) -> &str {
    origin
        .roles_anywhere
        .as_ref()
        .and_then(|r| r.role_arn.rsplit_once(":role/"))
        .map(|(_, name)| name.rsplit('/').next().unwrap_or(name))
        .and_then(|name| name.strip_suffix("-installation"))
        .filter(|p| {
            !p.is_empty()
                && p.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.')
                })
        })
        .unwrap_or(DEFAULT_PROJECT)
}

/// The registry host an origin's images are pulled from: the one named, or
/// the role's account's ECR in the region (the emulator's name in the
/// development mode).
pub fn registry_host(
    origin: &OriginSettings,
    dev: Option<&aws_client::dev::DevEndpoint>,
) -> String {
    if !origin.ecr_implied() {
        return origin.registry.clone();
    }
    let account = origin
        .roles_anywhere
        .as_ref()
        .and_then(|r| r.role_arn.split(':').nth(4))
        .unwrap_or_default();
    let region = origin.region.as_deref().unwrap_or_default();
    match dev {
        Some(dev) => dev.registry_host(account, region),
        None => format!("{account}.dkr.ecr.{region}.amazonaws.com"),
    }
}

/// What the release's images are under: the named registry
/// (`host[:port][/path]`), or the account's ECR and the release's project.
pub fn images_prefix(
    origin: &OriginSettings,
    dev: Option<&aws_client::dev::DevEndpoint>,
) -> String {
    if origin.ecr_implied() {
        format!("{}/{}", registry_host(origin, dev), project_of(origin))
    } else {
        origin.registry.trim_end_matches('/').to_string()
    }
}

/// An image pinned by digest: `<repo>@sha256:<64 hex>`, the repository of
/// letters, digits, `.`, `_`, `-`, `/` and `:` (a port).
pub fn check_pinned(image: &str) -> Result<(), String> {
    let Some((repo, digest)) = image.split_once("@sha256:") else {
        return Err("not pinned by digest (<repo>@sha256:<digest>)".into());
    };
    let hex = digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit());
    let repo_ok = !repo.is_empty()
        && repo.starts_with(|c: char| c.is_ascii_alphanumeric())
        && repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | ':'));
    if hex && repo_ok {
        Ok(())
    } else {
        Err("not <repo>@sha256:<64 hexadecimal digits>".into())
    }
}

/// An installation's id, as its certificate's CN and its reports' prefix
/// name it: 1 to 64 letters, digits, `-`, `_` or `.`, not starting with `.`.
pub fn check_installation(id: &str) -> Result<(), String> {
    let safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if id.is_empty() || id.len() > 64 || !id.chars().all(safe) || id.starts_with('.') {
        return Err(format!(
            "installation {id:?}: 1 to 64 letters, digits, '-', '_' or '.'"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const EXAMPLE: &str = r#"
installation = "inst-0001"
channel = "stable"

[aws]
region = "us-east-1"
bucket = "government-data-releases-123456789012"
trust_anchor_arn = "arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/a"
profile_arn = "arn:aws:rolesanywhere:us-east-1:123456789012:profile/p"
role_arn = "arn:aws:iam::123456789012:role/government-data-installation"
"#;

    #[test]
    fn a_complete_file_is_read() {
        let c = Config::parse(EXAMPLE).unwrap();
        assert_eq!(c.installation, "inst-0001");
        assert_eq!(c.channel, Channel::Stable);
        assert_eq!(c.origin.region.as_deref(), Some("us-east-1"));
        assert_eq!(c.origin.url, "s3://government-data-releases-123456789012");
        assert_eq!(c.origin.auth, "roles-anywhere");
        assert!(c.legacy_aws);
        assert_eq!(c.origin.signing_helper, Path::new(SIGNING_HELPER));
    }

    #[test]
    fn a_missing_or_unknown_key_is_refused() {
        let missing = EXAMPLE.replace("channel = \"stable\"\n", "");
        assert!(Config::parse(&missing).unwrap_err().contains("channel"));
        let unknown = EXAMPLE.replace("[aws]", "licence = \"x\"\n[aws]");
        assert!(Config::parse(&unknown).unwrap_err().contains("licence"));
        let channel = EXAMPLE.replace("\"stable\"", "\"nightly\"");
        assert!(Config::parse(&channel).is_err());
    }

    #[test]
    fn values_that_cannot_be_right_are_refused() {
        for (from, to, says) in [
            ("\"inst-0001\"", "\"../other\"", "installation"),
            ("\"inst-0001\"", "\"\"", "installation"),
            ("\"us-east-1\"", "\"us east\"", "aws.region"),
            (
                "\"government-data-releases-123456789012\"",
                "\"Bucket\"",
                "aws.bucket",
            ),
            ("arn:aws:iam::", "arn:aws:sts::", "aws.role_arn"),
            (
                "arn:aws:rolesanywhere:us-east-1:123456789012:profile",
                "x",
                "aws.profile_arn",
            ),
        ] {
            let err = Config::parse(&EXAMPLE.replace(from, to)).unwrap_err();
            assert!(err.contains(says), "{from} -> {to}: {err}");
        }
    }

    #[test]
    fn the_api_is_optional_and_only_https() {
        assert_eq!(Config::parse(EXAMPLE).unwrap().api, None);
        let with = format!("{EXAMPLE}\n[api]\nurl = \"https://qd.internal:8443\"\n");
        let api = Config::parse(&with).unwrap().api.unwrap();
        assert_eq!(api.url, "https://qd.internal:8443");
        for bad in [
            "http://qd.internal",
            "https://",
            "https:///api",
            "https://qd/api?x=1",
            "https://user@qd/api",
            "https://qd/a b",
        ] {
            let text = format!("{EXAMPLE}\n[api]\nurl = \"{bad}\"\n");
            assert!(
                Config::parse(&text).unwrap_err().contains("api.url"),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_api_url_may_carry_a_path_and_a_place_to_connect() {
        let with = format!(
            "{EXAMPLE}\n[api]\nurl = \"https://qd.internal:9443/api\"\nconnect = \"127.0.0.1:9443\"\n"
        );
        let api = Config::parse(&with).unwrap().api.unwrap();
        assert_eq!(api.url, "https://qd.internal:9443/api");
        assert_eq!(api.connect, Some("127.0.0.1:9443".parse().unwrap()));
        let v6 = with.replace("127.0.0.1:9443", "[::1]:9443");
        assert!(Config::parse(&v6).unwrap().api.unwrap().connect.is_some());
        for bad in ["qd.internal:9443", "127.0.0.1", "127.0.0.1:x"] {
            let text = with.replace("127.0.0.1:9443", bad);
            assert!(
                Config::parse(&text).unwrap_err().contains("connect"),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_helper_image_defaults_to_busybox_in_the_installation_s_registry() {
        assert_eq!(
            Config::parse(EXAMPLE).unwrap().helper_image_in(None),
            format!(
                "123456789012.dkr.ecr.us-east-1.amazonaws.com/government-data/tools/busybox@{HELPER_DIGEST}"
            )
        );
        // The development mode's registry is the emulator's (decision 0023).
        let dev = aws_client::dev::DevEndpoint::parse("http://127.0.0.1:4566").unwrap();
        assert_eq!(
            Config::parse(EXAMPLE).unwrap().helper_image_in(Some(&dev)),
            format!(
                "123456789012.dkr.ecr.us-east-1.localhost:4566/government-data/tools/busybox@{HELPER_DIGEST}"
            )
        );
        // Another release's project: its own repository (load test
        // 2026-12-09, finding 12).
        let other = EXAMPLE.replace(
            "role/government-data-installation",
            "role/qd-loadtest-installation",
        );
        assert_eq!(
            Config::parse(&other).unwrap().helper_image_in(None),
            format!(
                "123456789012.dkr.ecr.us-east-1.amazonaws.com/qd-loadtest/tools/busybox@{HELPER_DIGEST}"
            )
        );
        for (role, project) in [
            ("role/path/qd-x-installation", "qd-x"),
            ("role/someone-else", "government-data"),
            ("role/-installation", "government-data"),
            ("role/Bad Name-installation", "government-data"),
        ] {
            let text = EXAMPLE.replace("role/government-data-installation", role);
            assert_eq!(Config::parse(&text).unwrap().project(), project, "{role}");
        }
        let own = format!("r.example:5000/tools/bb@sha256:{}", "b".repeat(64));
        let text = EXAMPLE.replace("[aws]", &format!("helper_image = \"{own}\"\n[aws]"));
        assert_eq!(Config::parse(&text).unwrap().helper_image(), own);
        for bad in [
            "busybox:1.37.0".to_string(),
            format!("busybox@sha256:{}", "b".repeat(63)),
            format!("-x/busybox@sha256:{}", "b".repeat(64)),
            format!("bad repo@sha256:{}", "b".repeat(64)),
        ] {
            let text = EXAMPLE.replace("[aws]", &format!("helper_image = \"{bad}\"\n[aws]"));
            let err = Config::parse(&text).unwrap_err();
            assert!(err.contains("helper_image"), "{bad}: {err}");
        }
    }

    pub(crate) const GENERIC: &str = r#"
installation = "inst-0001"
channel = "stable"

[origin]
url = "https://releases.example.org/government-data"
auth = "mtls"
registry = "registry.example.org:5000/government-data"
registry_auth = "basic"
registry_username = "puller"
ca_file = "/etc/government-data/origin/ca.pem"
"#;

    #[test]
    fn the_generic_origin_is_read_and_the_aws_form_means_the_same() {
        let c = Config::parse(GENERIC).unwrap();
        assert!(!c.legacy_aws);
        assert_eq!(c.origin.auth, "mtls");
        assert_eq!(
            c.helper_image_in(None),
            format!("registry.example.org:5000/government-data/tools/busybox@{HELPER_DIGEST}")
        );
        // [aws] and the [origin] it means are the same settings.
        let legacy = Config::parse(EXAMPLE).unwrap();
        let written = format!(
            "installation = \"inst-0001\"\nchannel = \"stable\"\n\n{}",
            legacy.origin.toml().unwrap()
        );
        let again = Config::parse(&written).unwrap();
        assert_eq!(again.origin, legacy.origin);
        assert!(!again.legacy_aws);
        assert_eq!(again.helper_image_in(None), legacy.helper_image_in(None));
        // S3 at an S3-compatible endpoint with a prefix, no credentials.
        let s3 = GENERIC
            .replace(
                "https://releases.example.org/government-data",
                "s3://releases/qd/stable",
            )
            .replace(
                "auth = \"mtls\"",
                "auth = \"none\"\nendpoint = \"http://127.0.0.1:9000\"\nregion = \"us-east-1\"",
            );
        Config::parse(&s3).unwrap();
    }

    #[test]
    fn an_origin_that_cannot_be_used_is_refused() {
        for (from, to, says) in [
            ("auth = \"mtls\"", "auth = \"roles-anywhere\"", "auth"),
            ("https://releases", "ftp://releases", "url"),
            (
                "registry_auth = \"basic\"",
                "registry_auth = \"ecr\"",
                "ecr",
            ),
            ("registry_username = \"puller\"\n", "", "registry_username"),
            ("ca_file", "ca_files", "ca_files"),
        ] {
            let err = Config::parse(&GENERIC.replace(from, to)).unwrap_err();
            assert!(err.contains(says), "{from} -> {to}: {err}");
        }
        let both = format!(
            "{EXAMPLE}\n{}",
            &GENERIC[GENERIC.find("[origin]").unwrap()..]
        );
        assert!(Config::parse(&both).unwrap_err().contains("both"));
        let none = "installation = \"i\"\nchannel = \"stable\"\n";
        assert!(Config::parse(none).unwrap_err().contains("[origin]"));
    }

    #[test]
    fn it_is_loaded_from_its_file() {
        let dir = std::env::temp_dir().join(format!("agent-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent.toml");
        assert!(Config::load(&path).unwrap_err().contains("could not read"));
        std::fs::write(&path, EXAMPLE).unwrap();
        assert_eq!(
            Config::load(&path).unwrap(),
            Config::parse(EXAMPLE).unwrap()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
