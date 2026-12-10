//! Every image a platform version names is in the installations' registry
//! (their account's ECR, decision 0001, or any OCI registry under a path,
//! decision 0033), pinned by digest, and is there: `publish` checks it
//! before uploading or signing anything, so no index names an image an
//! installation cannot pull.

use aws_client::ecr::Ecr;
use index_model::PlatformVersion;

/// The installations' registry.
pub trait Registry {
    /// What every image is under: `<account>.dkr.ecr.<region>.amazonaws.com`,
    /// or a generic registry's `host[:port][/path]`.
    fn host(&self) -> Result<String, String>;
    /// Whether `repository` of the registry `registry_id` holds `digest`
    /// (`sha256:<hex>`).
    fn has_image(&self, registry_id: &str, repository: &str, digest: &str) -> Result<bool, String>;
}

impl Registry for Ecr {
    fn host(&self) -> Result<String, String> {
        self.authorization()
            .map(|auth| auth.host)
            .map_err(|e| e.to_string())
    }

    fn has_image(&self, registry_id: &str, repository: &str, digest: &str) -> Result<bool, String> {
        Ecr::has_image(self, registry_id, repository, digest).map_err(|e| e.to_string())
    }
}

/// A generic OCI registry (decision 0033): the distribution API's
/// `HEAD /v2/<path>/<repository>/manifests/<digest>`, anonymous, with a
/// user and password (basic), or with the bearer token its challenge
/// names.
pub struct OciRegistry {
    /// `host[:port]`.
    pub host: String,
    /// The path the release's images are under (may be empty).
    pub path: String,
    pub login: Option<(String, String)>,
    /// Plain HTTP (a local registry in development).
    pub insecure: bool,
    agent: ureq::Agent,
}

impl std::fmt::Debug for OciRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OciRegistry")
            .field("host", &self.host)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// What a manifest HEAD accepts: OCI and Docker, single and multi-arch.
const MANIFESTS: &str = "application/vnd.oci.image.index.v1+json, \
application/vnd.oci.image.manifest.v1+json, \
application/vnd.docker.distribution.manifest.list.v2+json, \
application/vnd.docker.distribution.manifest.v2+json";

impl OciRegistry {
    /// `registry` is `host[:port][/path]`.
    pub fn new(registry: &str, login: Option<(String, String)>, insecure: bool) -> Self {
        let registry = registry.trim_end_matches('/');
        let (host, path) = registry.split_once('/').unwrap_or((registry, ""));
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(std::time::Duration::from_secs(20)))
            .timeout_global(Some(std::time::Duration::from_secs(60)))
            .build()
            .into();
        Self {
            host: host.into(),
            path: path.into(),
            login,
            insecure,
            agent,
        }
    }

    /// Its TLS checked with the CA(s) of `pem` only (a private registry's).
    pub fn with_ca(mut self, pem: &[u8]) -> Result<Self, String> {
        use ureq::tls::{PemItem, RootCerts, TlsConfig};
        let mut roots = Vec::new();
        for item in ureq::tls::parse_pem(pem) {
            if let PemItem::Certificate(c) = item.map_err(|e| e.to_string())? {
                roots.push(c);
            }
        }
        if roots.is_empty() {
            return Err("the registry's CA file holds no PEM certificate".into());
        }
        self.agent = ureq::Agent::config_builder()
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::new_with_certs(&roots))
                    .build(),
            )
            .http_status_as_error(false)
            .timeout_connect(Some(std::time::Duration::from_secs(20)))
            .timeout_global(Some(std::time::Duration::from_secs(60)))
            .build()
            .into();
        Ok(self)
    }

    fn base(&self) -> String {
        format!(
            "{}://{}",
            if self.insecure { "http" } else { "https" },
            self.host
        )
    }

    fn basic(&self) -> Option<String> {
        use base64::Engine;
        self.login.as_ref().map(|(u, p)| {
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"))
            )
        })
    }

    fn head(&self, url: &str, auth: Option<&str>) -> Result<(u16, Option<String>), String> {
        let mut req = self.agent.head(url).header("accept", MANIFESTS);
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        let r = req.call().map_err(|e| format!("HEAD {url}: {e}"))?;
        let challenge = r
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        Ok((r.status().as_u16(), challenge))
    }

    /// A bearer token for `scope` from a `Bearer realm=…,service=…`
    /// challenge, asked with the basic login when there is one.
    fn bearer(&self, challenge: &str, scope: &str) -> Result<String, String> {
        let field = |name: &str| {
            challenge.split(',').find_map(|part| {
                let (k, v) = part.trim().trim_start_matches("Bearer ").split_once('=')?;
                (k.trim() == name).then(|| v.trim().trim_matches('"').to_string())
            })
        };
        let realm = field("realm").ok_or("the registry's challenge names no realm")?;
        let mut req = self.agent.get(&realm).query("scope", scope);
        if let Some(service) = field("service") {
            req = req.query("service", &service);
        }
        if let Some(b) = self.basic() {
            req = req.header("authorization", &b);
        }
        let r = req.call().map_err(|e| format!("GET {realm}: {e}"))?;
        if r.status().as_u16() != 200 {
            return Err(format!("GET {realm}: {}", r.status()));
        }
        let bytes = r
            .into_body()
            .read_to_vec()
            .map_err(|e| format!("GET {realm}: {e}"))?;
        let body: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| format!("GET {realm}: {e}"))?;
        body.get("token")
            .or_else(|| body.get("access_token"))
            .and_then(|t| t.as_str())
            .map(|t| format!("Bearer {t}"))
            .ok_or_else(|| format!("GET {realm}: no token"))
    }
}

impl Registry for OciRegistry {
    fn host(&self) -> Result<String, String> {
        Ok(if self.path.is_empty() {
            self.host.clone()
        } else {
            format!("{}/{}", self.host, self.path)
        })
    }

    /// `repository` is what follows [`Registry::host`]; `registry_id` is
    /// not used.
    fn has_image(
        &self,
        _registry_id: &str,
        repository: &str,
        digest: &str,
    ) -> Result<bool, String> {
        let name = if self.path.is_empty() {
            repository.to_string()
        } else {
            format!("{}/{repository}", self.path)
        };
        let url = format!("{}/v2/{name}/manifests/{digest}", self.base());
        let basic = self.basic();
        let (mut status, challenge) = self.head(&url, basic.as_deref())?;
        if status == 401 {
            if let Some(c) = challenge.filter(|c| c.starts_with("Bearer")) {
                let token = self.bearer(&c, &format!("repository:{name}:pull"))?;
                status = self.head(&url, Some(&token))?.0;
            }
        }
        match status {
            200 => Ok(true),
            404 => Ok(false),
            401 | 403 => Err(format!("{}: denied ({status})", self.host)),
            s => Err(format!("HEAD {url}: {s}")),
        }
    }
}

/// Every image of `version` in `registry`, by digest; the error names each
/// one that is not.
pub fn check(registry: &dyn Registry, version: &PlatformVersion) -> Result<(), String> {
    let host = registry.host().map_err(|e| format!("registry: {e}"))?;
    let registry_id = host.split('.').next().unwrap_or_default();
    let mut wrong = Vec::new();
    for (module, m) in &version.modules {
        for (name, image) in &m.images {
            let Some((repository, digest)) = image
                .strip_prefix(&format!("{host}/"))
                .and_then(|rest| rest.split_once('@'))
                .filter(|(repository, _)| !repository.is_empty())
            else {
                wrong.push(format!("{module}/{name}: {image} is not in {host}"));
                continue;
            };
            if !registry
                .has_image(registry_id, repository, digest)
                .map_err(|e| format!("registry: {e}"))?
            {
                wrong.push(format!("{module}/{name}: {image} is not in its repository"));
            }
        }
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} cannot be published: {}",
            version.version,
            wrong.join("; ")
        ))
    }
}
