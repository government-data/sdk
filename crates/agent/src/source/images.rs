//! Where a release's images are pulled from (decision 0033): an OCI
//! registry and how the agent logs in there. ECR hands a 12-hour token for
//! the installation's Roles Anywhere credentials; a generic registry takes
//! no login (anonymous), a user and a password kept on the server
//! (`basic`), or the machine's enrolment certificate (`mtls`, Docker's
//! `certs.d`). Whatever the registry, every image is pinned by digest in
//! the signed index: the registry decides who may read, not what is run.

use std::path::PathBuf;

use aws_client::client::AwsError;
use aws_client::ecr::Ecr;
use chrono::{DateTime, Utc};

/// How long a credential is taken to last when the registry does not say
/// (ECR's documented life; a basic password is handed again as often).
pub const LIFE: chrono::Duration = chrono::Duration::hours(12);

/// What to pull with: the registry, an optional login, and the files
/// Docker presents to it.
#[derive(Clone, PartialEq, Eq)]
pub struct PullCredential {
    /// `host[:port][/path]`: every image must be under it.
    pub registry: String,
    /// A user and a password (ECR's token, or `basic`); none: anonymous.
    pub login: Option<(String, String)>,
    /// When the login expires, when the registry says.
    pub expires_at: Option<DateTime<Utc>>,
    /// The client certificate and key Docker presents (`mtls`).
    pub client: Option<(PathBuf, PathBuf)>,
    /// A private CA Docker checks the registry's TLS with.
    pub ca: Option<PathBuf>,
}

impl std::fmt::Debug for PullCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PullCredential")
            .field("registry", &self.registry)
            .field("login", &self.login.as_ref().map(|(u, _)| u))
            .field("expires_at", &self.expires_at)
            .field("client", &self.client.is_some())
            .finish_non_exhaustive()
    }
}

impl PullCredential {
    /// The registry's host (`host[:port]`), what Docker logs in to.
    pub fn host(&self) -> &str {
        self.registry
            .split_once('/')
            .map_or(self.registry.as_str(), |(h, _)| h)
    }

    /// An anonymous credential for `registry`.
    pub fn anonymous(registry: &str) -> Self {
        Self {
            registry: registry.trim_end_matches('/').to_string(),
            login: None,
            expires_at: None,
            client: None,
            ca: None,
        }
    }
}

/// Where a pull credential comes from.
pub trait ImageSource {
    fn credential(&self) -> Result<PullCredential, AwsError>;
    /// `ecr`, `basic`, `mtls` or `none`.
    fn kind(&self) -> &'static str;
}

/// An origin's registry, boxed: what the service keeps to hand the token.
pub type BoxedImages = Box<dyn ImageSource>;

/// The account's ECR: a token for the installation's credentials.
#[derive(Debug, Clone)]
pub struct EcrSource {
    pub ecr: Ecr,
    pub ca: Option<PathBuf>,
}

impl ImageSource for EcrSource {
    fn credential(&self) -> Result<PullCredential, AwsError> {
        let (auth, expires_at) = self.ecr.authorization_until()?;
        Ok(PullCredential {
            registry: auth.host,
            login: Some((auth.user, auth.password)),
            expires_at,
            client: None,
            ca: self.ca.clone(),
        })
    }

    fn kind(&self) -> &'static str {
        "ecr"
    }
}

/// A generic OCI registry: anonymous, `basic` or `mtls`.
#[derive(Clone)]
pub struct OciSource {
    pub registry: String,
    /// `basic`'s user and password.
    pub login: Option<(String, String)>,
    pub client: Option<(PathBuf, PathBuf)>,
    pub ca: Option<PathBuf>,
}

impl std::fmt::Debug for OciSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OciSource")
            .field("registry", &self.registry)
            .field("kind", &self.kind())
            .finish_non_exhaustive()
    }
}

impl ImageSource for OciSource {
    fn credential(&self) -> Result<PullCredential, AwsError> {
        Ok(PullCredential {
            registry: self.registry.trim_end_matches('/').to_string(),
            login: self.login.clone(),
            expires_at: self.login.as_ref().map(|_| Utc::now() + LIFE),
            client: self.client.clone(),
            ca: self.ca.clone(),
        })
    }

    fn kind(&self) -> &'static str {
        match (&self.login, &self.client) {
            (Some(_), _) => "basic",
            (None, Some(_)) => "mtls",
            (None, None) => "none",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generic_registry_s_credential_says_what_it_carries() {
        let none = OciSource {
            registry: "registry.example:5000/qd/".into(),
            login: None,
            client: None,
            ca: None,
        };
        let c = none.credential().unwrap();
        assert_eq!(c.registry, "registry.example:5000/qd");
        assert_eq!(c.host(), "registry.example:5000");
        assert_eq!(c.login, None);
        assert_eq!(none.kind(), "none");
        let basic = OciSource {
            login: Some(("puller".into(), "secret".into())),
            ..none.clone()
        };
        assert_eq!(basic.kind(), "basic");
        let c = basic.credential().unwrap();
        assert!(c.expires_at.is_some());
        assert!(!format!("{c:?}").contains("secret"));
        let mtls = OciSource {
            client: Some(("c.pem".into(), "k.pem".into())),
            ..none
        };
        assert_eq!(mtls.kind(), "mtls");
    }
}
