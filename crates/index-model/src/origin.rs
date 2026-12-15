//! A release origin in its generic form (decision 0033): where an
//! installation reads its signed index and packages (`url`: an S3 bucket
//! and prefix, or an HTTPS base), how it is let in there (`auth`), and the
//! OCI registry its images are pulled from (`registry`, `registry_auth`).
//!
//! Trust never depends on the transport: the index is signed, each package
//! is named by its SHA-256 and each image by its digest, whatever the store
//! or the registry. The transport's authentication only decides who may
//! read.
//!
//! The AWS form of decision 0032 ([`Origin`]) is the special case `s3://`
//! bucket without a prefix, `roles-anywhere`, the role's account's ECR: it
//! maps both ways ([`ReleaseOrigin::from_legacy`], [`ReleaseOrigin::legacy`])
//! and keeps its fingerprint, so a move an older agent declined stays
//! declined.

use serde::{Deserialize, Serialize};

use crate::Origin;

/// The store's authentication kinds.
pub const AUTH_ROLES_ANYWHERE: &str = "roles-anywhere";
/// An S3 access key kept on the server (`/etc/government-data/origin/access-key`).
pub const AUTH_ACCESS_KEY: &str = "access-key";
/// The machine's enrolment certificate presented to an HTTPS server.
pub const AUTH_MTLS: &str = "mtls";
/// No authentication: the signature, the SHA-256 and the digests alone.
pub const AUTH_NONE: &str = "none";

/// The registry's authentication kinds.
pub const REGISTRY_ECR: &str = "ecr";
/// A user and a password kept on the server
/// (`/etc/government-data/origin/registry-password`).
pub const REGISTRY_BASIC: &str = "basic";
pub const REGISTRY_MTLS: &str = "mtls";
pub const REGISTRY_NONE: &str = "none";

/// A release origin, generic (decision 0033).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseOrigin {
    /// `s3://bucket[/prefix]` or `https://host[:port][/path]`.
    pub url: String,
    /// [`AUTH_ROLES_ANYWHERE`], [`AUTH_ACCESS_KEY`] (`s3://`), [`AUTH_MTLS`]
    /// (`https://`) or [`AUTH_NONE`].
    pub auth: String,
    /// `host[:port][/path]`, the registry and the path its images are under;
    /// empty: the role's account's ECR in the region (`roles-anywhere`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub registry: String,
    /// [`REGISTRY_ECR`], [`REGISTRY_BASIC`], [`REGISTRY_MTLS`] or
    /// [`REGISTRY_NONE`]; empty: ECR when the registry is the account's,
    /// otherwise none ([`ReleaseOrigin::registry_kind`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub registry_auth: String,
    /// The user of a `basic` registry (its password stays on the server).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub registry_username: String,
    /// The bucket's region (S3); Roles Anywhere's too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// An S3-compatible service's endpoint (`http[s]://host[:port]`, path
    /// style); none: AWS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// The IAM Roles Anywhere names the enrolment certificate is traded
    /// with (`roles-anywhere` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roles_anywhere: Option<RolesAnywhere>,
    /// The new origin's index public key (PEM), when announced with a move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_key: Option<String>,
    /// When a move was announced (RFC 3339): for people.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub at: String,
    /// Why, in words an administrator reads.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// IAM Roles Anywhere's three names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolesAnywhere {
    pub trust_anchor_arn: String,
    pub profile_arn: String,
    pub role_arn: String,
}

/// Where an origin's files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// A bucket and the prefix every key is under (no leading or trailing
    /// `/`; empty: the bucket's root).
    S3 { bucket: String, prefix: String },
    /// A base URL without a trailing `/`; a key is `<base>/<key>`.
    Https { base: String },
}

impl ReleaseOrigin {
    /// The AWS form of decision 0032, as this form says it.
    pub fn from_legacy(o: &Origin) -> Self {
        Self {
            url: format!("s3://{}", o.bucket),
            auth: AUTH_ROLES_ANYWHERE.into(),
            registry: String::new(),
            registry_auth: String::new(),
            registry_username: String::new(),
            region: Some(o.region.clone()),
            endpoint: None,
            roles_anywhere: Some(RolesAnywhere {
                trust_anchor_arn: o.trust_anchor_arn.clone(),
                profile_arn: o.profile_arn.clone(),
                role_arn: o.role_arn.clone(),
            }),
            index_key: o.index_key.clone(),
            at: o.at.clone(),
            note: o.note.clone(),
        }
    }

    /// The AWS form, when this origin is one (an `s3://` bucket at AWS
    /// without a prefix, Roles Anywhere, the account's ECR): what an agent
    /// of decision 0032 reads as `moved_to`.
    pub fn legacy(&self) -> Option<Origin> {
        let ra = self.roles_anywhere.as_ref()?;
        let region = self.region.as_ref()?;
        let plain = self.auth == AUTH_ROLES_ANYWHERE
            && self.endpoint.is_none()
            && self.registry.is_empty()
            && matches!(self.registry_auth.as_str(), "" | REGISTRY_ECR)
            && self.registry_username.is_empty();
        match self.location().ok()? {
            Location::S3 { bucket, prefix } if plain && prefix.is_empty() => Some(Origin {
                region: region.clone(),
                bucket,
                trust_anchor_arn: ra.trust_anchor_arn.clone(),
                profile_arn: ra.profile_arn.clone(),
                role_arn: ra.role_arn.clone(),
                index_key: self.index_key.clone(),
                at: self.at.clone(),
                note: self.note.clone(),
            }),
            _ => None,
        }
    }

    /// Where the files are, from [`Self::url`].
    pub fn location(&self) -> Result<Location, String> {
        let url = self.url.trim_end_matches('/');
        if let Some(rest) = url.strip_prefix("s3://") {
            let (bucket, prefix) = rest.split_once('/').unwrap_or((rest, ""));
            let bucket_char =
                |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.';
            if bucket.len() < 3 || bucket.len() > 63 || !bucket.chars().all(bucket_char) {
                return Err(format!(
                    "url {:?}: {bucket:?} is not a bucket name",
                    self.url
                ));
            }
            check_path(prefix).map_err(|e| format!("url {:?}: the prefix {e}", self.url))?;
            return Ok(Location::S3 {
                bucket: bucket.into(),
                prefix: prefix.into(),
            });
        }
        if let Some(rest) = url.strip_prefix("https://") {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            check_host(host).map_err(|e| format!("url {:?}: {e}", self.url))?;
            check_path(path).map_err(|e| format!("url {:?}: the path {e}", self.url))?;
            return Ok(Location::Https { base: url.into() });
        }
        Err(format!(
            "url {:?} is not s3://bucket[/prefix] nor https://host[:port][/path]",
            self.url
        ))
    }

    /// The registry's authentication: the one named, or ECR when the
    /// registry is the account's (empty, `roles-anywhere`), else none.
    pub fn registry_kind(&self) -> &str {
        if !self.registry_auth.is_empty() {
            return &self.registry_auth;
        }
        if self.registry.is_empty() && self.auth == AUTH_ROLES_ANYWHERE {
            REGISTRY_ECR
        } else {
            REGISTRY_NONE
        }
    }

    /// The role's account (`roles-anywhere`), else empty.
    pub fn account(&self) -> &str {
        self.roles_anywhere
            .as_ref()
            .and_then(|r| r.role_arn.split(':').nth(4))
            .unwrap_or_default()
    }

    /// The registry as AWS names it when [`Self::registry`] is empty: the
    /// role's account's ECR in the region (the development mode names it
    /// otherwise: the agent's own resolution).
    pub fn aws_registry(&self) -> String {
        if !self.registry.is_empty() {
            return self.registry.clone();
        }
        format!(
            "{}.dkr.ecr.{}.amazonaws.com",
            self.account(),
            self.region.as_deref().unwrap_or_default()
        )
    }

    /// The values an agent could not use, refused before it acts on them.
    pub fn validate(&self) -> Result<(), String> {
        let location = self.location()?;
        let s3 = matches!(location, Location::S3 { .. });
        let auths: &[&str] = if s3 {
            &[AUTH_ROLES_ANYWHERE, AUTH_ACCESS_KEY, AUTH_NONE]
        } else {
            &[AUTH_MTLS, AUTH_NONE]
        };
        if !auths.contains(&self.auth.as_str()) {
            return Err(format!(
                "auth {:?}: one of {} for {}",
                self.auth,
                auths.join(", "),
                if s3 { "s3://" } else { "https://" }
            ));
        }
        if let Some(region) = &self.region {
            let ok = !region.is_empty()
                && region
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
            if !ok {
                return Err(format!("region {region:?} is not a region"));
            }
        }
        if let Some(endpoint) = &self.endpoint {
            if !s3 {
                return Err("endpoint is for an s3:// origin only".into());
            }
            let rest = endpoint
                .strip_prefix("https://")
                .or_else(|| endpoint.strip_prefix("http://"))
                .map(|r| r.trim_end_matches('/'))
                .ok_or_else(|| format!("endpoint {endpoint:?} is not http[s]://host[:port]"))?;
            check_host(rest).map_err(|e| format!("endpoint {endpoint:?}: {e}"))?;
        }
        match (&self.roles_anywhere, self.auth == AUTH_ROLES_ANYWHERE) {
            (Some(ra), true) => {
                if self.region.is_none() {
                    return Err("roles-anywhere needs a region".into());
                }
                for (name, arn, service) in [
                    ("trust_anchor_arn", &ra.trust_anchor_arn, "rolesanywhere"),
                    ("profile_arn", &ra.profile_arn, "rolesanywhere"),
                    ("role_arn", &ra.role_arn, "iam"),
                ] {
                    let prefix = format!("arn:aws:{service}:");
                    if !arn.starts_with(&prefix) || arn.chars().any(char::is_whitespace) {
                        return Err(format!("{name} is not an {service} ARN"));
                    }
                }
            }
            (None, true) => return Err("roles-anywhere needs its three ARNs".into()),
            (Some(_), false) => {
                return Err(format!(
                    "the Roles Anywhere ARNs are for auth roles-anywhere, not {}",
                    self.auth
                ))
            }
            (None, false) => {}
        }
        if self.registry.is_empty() {
            if self.auth != AUTH_ROLES_ANYWHERE {
                return Err("registry is required (host[:port][/path]) unless auth is roles-anywhere (the account's ECR)".into());
            }
        } else {
            check_registry(&self.registry)?;
        }
        match self.registry_kind() {
            REGISTRY_ECR => {
                if self.auth != AUTH_ROLES_ANYWHERE {
                    return Err("registry_auth ecr needs auth roles-anywhere".into());
                }
            }
            REGISTRY_BASIC => {
                let u = &self.registry_username;
                if u.is_empty() || u.len() > 64 || !u.chars().all(|c| c.is_ascii_graphic()) {
                    return Err("registry_auth basic needs registry_username".into());
                }
            }
            REGISTRY_MTLS | REGISTRY_NONE => {}
            other => {
                return Err(format!(
                    "registry_auth {other:?}: one of ecr, basic, mtls, none"
                ))
            }
        }
        if self.registry_kind() != REGISTRY_BASIC && !self.registry_username.is_empty() {
            return Err("registry_username is for registry_auth basic only".into());
        }
        if let Some(pem) = &self.index_key {
            crate::IndexKey::from_public_key_pem(pem).map_err(|e| format!("index_key: {e}"))?;
        }
        Ok(())
    }

    /// The same place (the key, the time and the note aside).
    pub fn same_place(&self, other: &ReleaseOrigin) -> bool {
        if let (Some(a), Some(b)) = (self.legacy(), other.legacy()) {
            return a.same_place(&b);
        }
        let place = |o: &ReleaseOrigin| {
            (
                o.url.trim_end_matches('/').to_string(),
                o.auth.clone(),
                o.aws_registry(),
                o.registry_kind().to_string(),
                o.registry_username.clone(),
                o.region.clone(),
                o.endpoint
                    .clone()
                    .map(|e| e.trim_end_matches('/').to_string()),
                o.roles_anywhere.clone(),
            )
        };
        place(self) == place(other)
    }

    /// A short fingerprint (16 hex digits): the AWS form's own when it is
    /// one, so a move an older agent noted keeps its name; otherwise the
    /// SHA-256 of this record's JSON.
    pub fn fingerprint(&self) -> String {
        if let Some(o) = self.legacy() {
            return o.fingerprint();
        }
        use sha2::{Digest, Sha256};
        let json = serde_json::to_vec(self).unwrap_or_default();
        hex::encode(Sha256::digest(json))[..16].to_string()
    }
}

/// `host[:port]`: letters, digits, `.` and `-`, a numeric port.
fn check_host(hostport: &str) -> Result<(), String> {
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (hostport, None),
    };
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        && !host.starts_with(['.', '-']);
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.len() <= 5 && p.parse::<u16>().is_ok());
    if host_ok && port_ok {
        Ok(())
    } else {
        Err(format!("{hostport:?} is not host[:port]"))
    }
}

/// A key prefix or a URL path: letters, digits, `.`, `_`, `-`, `~` and `/`,
/// no empty, `.` or `..` segment.
fn check_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Ok(());
    }
    let ok = path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '~' | '/'))
        && path
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..");
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{path:?} is not a path (letters, digits, . _ - ~ and /)"
        ))
    }
}

/// `host[:port][/path]`, as an image reference starts.
fn check_registry(registry: &str) -> Result<(), String> {
    let (host, path) = registry.split_once('/').unwrap_or((registry, ""));
    check_host(host).map_err(|e| format!("registry {registry:?}: {e}"))?;
    let path_ok = path.is_empty()
        || (path.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-' | '/')
        }) && path
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != ".."));
    if path_ok {
        Ok(())
    } else {
        Err(format!(
            "registry {registry:?}: the path is lowercase letters, digits, . _ - and /"
        ))
    }
}
