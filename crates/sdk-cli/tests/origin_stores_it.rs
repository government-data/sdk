//! `qsdk publish` into the stores of decision 0033, against real local
//! services that `tools/verify/generic-origin.sh` starts and names in
//! `QD_VERIFY_*`: an S3-compatible service (RustFS) under a prefix, with a
//! static key; a directory tree a static HTTPS server serves; and a
//! generic OCI registry (registry:2, basic login) checked for every image
//! by digest. Signed by a test key (`QD_VERIFY_SIGNING_KEY`, PKCS#8 PEM),
//! not KMS. Ignored unless run by that script:
//!
//!   cargo test -p sdk-cli --test origin_stores_it -- --ignored

use std::path::Path;

use aws_client::client::{Account, Bucket};
use aws_client::credentials::{Credentials, Static};
use chrono::Utc;
use index_model::{Channel, IndexKey};
use p256::ecdsa::signature::hazmat::PrehashSigner;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::DecodePrivateKey;

use sdk_cli::publish::images::{OciRegistry, Registry};
use sdk_cli::publish::input::parse;
use sdk_cli::publish::scan::{Allowlist, Mode, Policy, Scanner, Severity, Vulnerability};
use sdk_cli::publish::stores::{DirStore, Prefixed};
use sdk_cli::publish::{publish, DigestSigner, Scanning, Store};

fn var(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is not set: run tools/verify/generic-origin.sh"))
}

struct KeySigner(SigningKey);

impl DigestSigner for KeySigner {
    fn sign_digest(&self, digest: &[u8; 32]) -> Result<Vec<u8>, String> {
        let s: Signature = self.0.sign_prehash(digest).map_err(|e| e.to_string())?;
        Ok(s.to_der().as_bytes().to_vec())
    }
}

struct NoScan;

impl Scanner for NoScan {
    fn describe(&self) -> String {
        "none".into()
    }
    fn scan(&self, _: &str) -> Result<Vec<Vulnerability>, String> {
        Ok(Vec::new())
    }
}

fn scanning() -> Scanning<'static> {
    Scanning {
        scanner: Box::leak(Box::new(NoScan)),
        policy: Box::leak(Box::new(Policy {
            mode: Mode::Off,
            threshold: Severity::Critical,
            allowlist: Allowlist::default(),
        })),
        report_file: None,
    }
}

fn package() -> Vec<u8> {
    let manifest = "name: core\nversion: 1.4.0\n";
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut b = tar::Builder::new(gz);
    let mut h = tar::Header::new_gnu();
    h.set_size(manifest.len() as u64);
    h.set_mode(0o644);
    h.set_cksum();
    b.append_data(&mut h, "module.yaml", manifest.as_bytes())
        .unwrap();
    b.into_inner().unwrap().finish().unwrap()
}

/// The version: one module, its package, the image pushed to the registry.
fn release(image: &str) -> sdk_cli::publish::input::Release {
    let d = std::env::temp_dir().join(format!("origin-stores-it-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("core.tar.gz"), package()).unwrap();
    let text = format!(
        r#"
version = "1.4.0"
upgrade_from = ">=1.3.0, <1.4.0"
[rollout]
percent = 100
[modules.core]
version = "1.4.0"
package = "core.tar.gz"
[modules.core.images]
api = "{image}"
"#
    );
    let r = parse(&text, &d).unwrap();
    std::fs::remove_dir_all(d).unwrap();
    r
}

fn signing() -> (KeySigner, IndexKey) {
    let pem = std::fs::read_to_string(var("QD_VERIFY_SIGNING_KEY")).unwrap();
    let key = SigningKey::from_pkcs8_pem(&pem).unwrap();
    let public = std::fs::read_to_string(var("QD_VERIFY_INDEX_KEY")).unwrap();
    (
        KeySigner(key),
        IndexKey::from_public_key_pem(&public).unwrap(),
    )
}

fn registry() -> OciRegistry {
    OciRegistry::new(
        &var("QD_VERIFY_REGISTRY"),
        Some((
            var("QD_VERIFY_REGISTRY_USER"),
            var("QD_VERIFY_REGISTRY_PASSWORD"),
        )),
        true,
    )
}

fn publish_into(store: &dyn Store) {
    let (signer, key) = signing();
    let done = publish(
        store,
        &signer,
        &registry(),
        scanning(),
        &key,
        Channel::Stable,
        release(&var("QD_VERIFY_IMAGE")),
        Utc::now(),
    )
    .unwrap();
    assert!(done.sequence >= 1);
    let json = store.get_if_exists("index/stable.json").unwrap().unwrap();
    let sig = store
        .get_if_exists("index/stable.json.sig")
        .unwrap()
        .unwrap();
    let index = index_model::verify(&json, &String::from_utf8(sig).unwrap(), &key).unwrap();
    assert_eq!(index.versions[0].version.to_string(), "1.4.0");
    assert!(store
        .get_if_exists("packages/core/1.4.0.tar.gz")
        .unwrap()
        .is_some());
}

/// The registry: the pushed image found by digest with the login, a
/// missing digest not, and no login refused.
#[test]
#[ignore = "needs the services of tools/verify/generic-origin.sh"]
fn a_generic_registry_is_checked_by_digest() {
    let image = var("QD_VERIFY_IMAGE");
    let r = registry();
    let host = r.host().unwrap();
    let (repository, digest) = image
        .strip_prefix(&format!("{host}/"))
        .and_then(|rest| rest.split_once('@'))
        .unwrap();
    assert!(r.has_image("", repository, digest).unwrap());
    let missing = format!("sha256:{}", "0".repeat(64));
    assert!(!r.has_image("", repository, &missing).unwrap());
    let anonymous = OciRegistry::new(&var("QD_VERIFY_REGISTRY"), None, true);
    let err = anonymous.has_image("", repository, digest).unwrap_err();
    assert!(err.contains("denied"), "{err}");
    // A version naming an image the registry lacks is not published.
    let (signer, key) = signing();
    let dir = DirStore::new(
        &std::env::temp_dir().join(format!("origin-it-refused-{}", std::process::id())),
    );
    let wrong = format!("{host}/{repository}@{missing}");
    let err = publish(
        &dir,
        &signer,
        &r,
        scanning(),
        &key,
        Channel::Stable,
        release(&wrong),
        Utc::now(),
    )
    .unwrap_err();
    assert!(err.contains("core/api"), "{err}");
    assert!(dir.get_if_exists("index/stable.json").unwrap().is_none());
}

/// An S3-compatible service under a prefix, with its own key.
#[test]
#[ignore = "needs the services of tools/verify/generic-origin.sh"]
fn a_release_is_published_into_an_s3_compatible_bucket_under_a_prefix() {
    let endpoint =
        aws_client::dev::DevEndpoint::parse_named(&var("QD_VERIFY_S3_ENDPOINT"), "endpoint")
            .unwrap();
    let credentials = Static(Credentials {
        access_key_id: var("QD_VERIFY_S3_KEY"),
        secret_access_key: var("QD_VERIFY_S3_SECRET"),
        session_token: None,
        expiration: None,
    });
    let account = Account::new(
        "us-east-1",
        Box::new(credentials),
        Box::new(aws_client::http::Https::default()),
    )
    .with_endpoint(Some(endpoint));
    let bucket = Bucket::new(std::rc::Rc::new(account), &var("QD_VERIFY_S3_BUCKET"));
    let store = Prefixed::new(bucket, &var("QD_VERIFY_S3_PREFIX"));
    publish_into(&store);
    // What is under the prefix is listed by its own keys.
    let listed = store.list("index/").unwrap();
    assert!(
        listed.contains(&"index/stable.json".to_string()),
        "{listed:?}"
    );
}

/// A directory tree, served as it is by a static HTTPS server.
#[test]
#[ignore = "needs the services of tools/verify/generic-origin.sh"]
fn a_release_is_published_into_a_tree_to_serve() {
    let tree = var("QD_VERIFY_TREE");
    let store = DirStore::new(Path::new(&tree));
    publish_into(&store);
    assert!(Path::new(&tree).join("index/stable.json.sig").is_file());
}
