//! The release origin's providers (decision 0033): the store the signed
//! index and the packages are read from ([`store::OriginStore`]) and the
//! registry the images are pulled from ([`images::ImageSource`]), opened
//! from `[origin]` ([`open`]).
//!
//! | `url`      | `auth`           | how                                         |
//! |------------|------------------|---------------------------------------------|
//! | `s3://`    | `roles-anywhere` | the enrolment certificate traded at AWS     |
//! | `s3://`    | `access-key`     | `origin/access-key`, any S3-compatible host |
//! | `s3://`    | `none`           | unsigned GETs (a public bucket)             |
//! | `https://` | `mtls`           | the enrolment certificate presented         |
//! | `https://` | `none`           | plain GETs                                  |
//!
//! Registries: `ecr` (the account's, Roles Anywhere's token), `basic`
//! (`registry_username` and `origin/registry-password`), `mtls` (the
//! enrolment certificate in Docker's `certs.d`), `none`.

pub mod images;
pub mod secrets;
pub mod store;

use std::rc::Rc;
use std::time::Duration;

use aws_client::client::{Account, Bucket};
use aws_client::credentials::{Credentials, Static};
use aws_client::dev::DevEndpoint;
use aws_client::ecr::Ecr;
use aws_client::http::{Https, Transport};
use index_model::{Location, AUTH_ACCESS_KEY, AUTH_MTLS, AUTH_NONE, AUTH_ROLES_ANYWHERE};
use ureq::tls::{Certificate, ClientCert, PemItem, PrivateKey, RootCerts, TlsConfig};

use crate::aws::credentials::{Cached, SigningHelper};
use crate::config::OriginSettings;
use crate::paths::Paths;
use images::{EcrSource, ImageSource, OciSource};
use secrets::Secrets;
use store::{HttpsStore, OriginStore, S3Store};

/// An origin opened: its store, its registry, and the development mode's
/// endpoint when it is on (decision 0023: an emulator for AWS's calls).
pub struct Opened {
    pub store: Box<dyn OriginStore>,
    pub images: Box<dyn ImageSource>,
    pub dev: Option<DevEndpoint>,
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opened")
            .field("store", &self.store.describe())
            .field("images", &self.images.kind())
            .finish_non_exhaustive()
    }
}

/// Open `origin` with the installation's certificate and key (`paths`) and
/// its `secrets`. Nothing is asked yet: a credential is asked for at the
/// first call.
pub fn open(origin: &OriginSettings, paths: &Paths, secrets: &Secrets) -> Result<Opened, String> {
    let spec = origin.release_origin(None);
    spec.validate().map_err(|e| format!("origin: {e}"))?;
    let ca = origin.ca_file.clone();
    let client = || (paths.certificate(), paths.private_key());
    let mut dev = None;
    let mut ecr_account: Option<Rc<Account>> = None;
    let store: Box<dyn OriginStore> = match spec.location()? {
        Location::S3 { bucket, prefix } => {
            let (store, d, account) = s3_store(origin, paths, secrets, &bucket, &prefix)?;
            dev = d;
            ecr_account = account;
            store
        }
        Location::Https { base } => {
            let presented = match origin.auth.as_str() {
                AUTH_MTLS => Some(client()),
                AUTH_NONE => None,
                other => return Err(format!("auth {other:?} is not for https://")),
            };
            Box::new(HttpsStore {
                base,
                transport: transport(ca.as_deref(), presented.as_ref())?,
            })
        }
    };
    let images: Box<dyn ImageSource> = match spec.registry_kind() {
        index_model::REGISTRY_ECR => Box::new(EcrSource {
            ecr: Ecr::new(ecr_account.ok_or("registry_auth ecr needs auth roles-anywhere")?),
            ca: ca.clone(),
        }),
        kind => {
            let login = if kind == index_model::REGISTRY_BASIC {
                let password = secrets.registry_password.clone().ok_or(
                    "registry_auth basic: /etc/government-data/origin/registry-password is missing \
                     (qd origin set --registry-password-file FILE puts it)",
                )?;
                Some((origin.registry_username.clone(), password))
            } else {
                None
            };
            Box::new(OciSource {
                registry: origin.registry.clone(),
                login,
                client: (kind == index_model::REGISTRY_MTLS).then(client),
                ca: ca.clone(),
            })
        }
    };
    Ok(Opened { store, images, dev })
}

/// An `s3://` origin's store, the development endpoint when on, and the
/// account Roles Anywhere reaches (ECR's).
type S3Opened = (
    Box<dyn OriginStore>,
    Option<DevEndpoint>,
    Option<Rc<Account>>,
);

fn s3_store(
    origin: &OriginSettings,
    paths: &Paths,
    secrets: &Secrets,
    bucket: &str,
    prefix: &str,
) -> Result<S3Opened, String> {
    let ca = origin.ca_file.clone();
    let region = origin.region.as_deref().unwrap_or("us-east-1");
    let endpoint = origin
        .endpoint
        .as_deref()
        .map(|e| DevEndpoint::parse_named(e, "origin.endpoint"))
        .transpose()?;
    let in_bucket = |account: Rc<Account>| -> Box<dyn OriginStore> {
        Box::new(S3Store::new(Bucket::new(account, bucket), bucket, prefix))
    };
    match origin.auth.as_str() {
        AUTH_ROLES_ANYWHERE => {
            let ra = origin
                .roles_anywhere
                .as_ref()
                .ok_or("roles-anywhere needs [origin.roles_anywhere]")?;
            let helper = SigningHelper {
                helper: origin.signing_helper.clone(),
                certificate: paths.certificate(),
                private_key: paths.private_key(),
                trust_anchor_arn: ra.trust_anchor_arn.clone(),
                profile_arn: ra.profile_arn.clone(),
                role_arn: ra.role_arn.clone(),
                region: region.into(),
            };
            let (account, dev) = aws_client::dev::account(
                region,
                Box::new(Cached::new(helper)),
                transport(ca.as_deref(), None)?,
            )?;
            let account = if dev.is_none() {
                account.with_endpoint(endpoint)
            } else {
                account
            };
            let account = Rc::new(account);
            Ok((in_bucket(account.clone()), dev, Some(account)))
        }
        AUTH_ACCESS_KEY => {
            let (id, secret) = secrets.access_key.clone().ok_or(
                "auth access-key: /etc/government-data/origin/access-key is missing \
                 (qd origin set --access-key-file FILE puts it)",
            )?;
            let credentials = Static(Credentials {
                access_key_id: id,
                secret_access_key: secret,
                session_token: None,
                expiration: None,
            });
            let account = Account::new(
                region,
                Box::new(credentials),
                transport(ca.as_deref(), None)?,
            )
            .with_endpoint(endpoint);
            Ok((in_bucket(Rc::new(account)), None, None))
        }
        AUTH_NONE => {
            let mut base = match &endpoint {
                Some(e) => format!("{}/{bucket}", e.url()),
                None => format!("https://{bucket}.s3.{region}.amazonaws.com"),
            };
            if !prefix.is_empty() {
                base = format!("{base}/{prefix}");
            }
            let store = HttpsStore {
                base,
                transport: transport(ca.as_deref(), None)?,
            };
            Ok((Box::new(store), None, None))
        }
        other => Err(format!("auth {other:?} is not for s3://")),
    }
}

/// HTTPS (or HTTP, for an S3-compatible endpoint that says so) with the
/// Mozilla roots, or only the CA(s) of `ca` when given; presenting
/// `client` (certificate and key files) when given.
pub fn transport(
    ca: Option<&std::path::Path>,
    client: Option<&(std::path::PathBuf, std::path::PathBuf)>,
) -> Result<Box<dyn Transport>, String> {
    if ca.is_none() && client.is_none() {
        return Ok(Box::new(Https::default()));
    }
    let read = |p: &std::path::Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let mut tls = TlsConfig::builder();
    if let Some(ca) = ca {
        let roots = certificates(&read(ca)?).map_err(|e| format!("{}: {e}", ca.display()))?;
        if roots.is_empty() {
            return Err(format!("{} holds no PEM certificate", ca.display()));
        }
        tls = tls.root_certs(RootCerts::new_with_certs(&roots));
    }
    if let Some((cert, key)) = client {
        let chain = certificates(&read(cert)?).map_err(|e| format!("{}: {e}", cert.display()))?;
        if chain.is_empty() {
            return Err(format!("{} holds no PEM certificate", cert.display()));
        }
        let key =
            PrivateKey::from_pem(&read(key)?).map_err(|e| format!("{}: {e}", key.display()))?;
        tls = tls.client_cert(Some(ClientCert::new_with_certs(&chain, key)));
    }
    let config = ureq::Agent::config_builder()
        .tls_config(tls.build())
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_secs(600)))
        .build();
    Ok(Box::new(Https::with_agent(config.into())))
}

fn certificates(pem: &[u8]) -> Result<Vec<Certificate<'static>>, ureq::Error> {
    let mut out = Vec::new();
    for item in ureq::tls::parse_pem(pem) {
        if let PemItem::Certificate(c) = item? {
            out.push(c);
        }
    }
    Ok(out)
}
