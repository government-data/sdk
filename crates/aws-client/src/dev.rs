//! The development mode (decision 0023): every AWS call goes to one local
//! endpoint, an AWS emulator such as Floci, with the credentials of the
//! environment instead of an installation's Roles Anywhere trade. It is on
//! only while [`VARIABLE`] is set to a URL; unset or empty, nothing changes.
//! A real account is never reached through it: it is for development and
//! tests on one machine.

use crate::client::Account;
use crate::credentials::{CredentialSource, Environment};
use crate::http::Transport;

/// The switch: `http://127.0.0.1:4566`, the emulator's one endpoint.
pub const VARIABLE: &str = "QD_DEV_AWS_ENDPOINT";

/// The emulator's endpoint: `http[s]://host[:port]`, without a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevEndpoint {
    base: String,
}

impl DevEndpoint {
    /// The endpoint [`VARIABLE`] names, or `None` when it is unset or
    /// empty. A value that is not an endpoint is an error, never ignored.
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_value(std::env::var(VARIABLE).ok().as_deref())
    }

    /// As [`DevEndpoint::from_env`], from the variable's value.
    pub fn from_value(value: Option<&str>) -> Result<Option<Self>, String> {
        match value.map(str::trim) {
            None | Some("") => Ok(None),
            Some(v) => Self::parse(v).map(Some),
        }
    }

    /// `http[s]://host[:port]`, a trailing `/` allowed.
    pub fn parse(value: &str) -> Result<Self, String> {
        Self::parse_named(value, VARIABLE)
    }

    /// As [`DevEndpoint::parse`], for an S3-compatible service's endpoint
    /// that is not the development mode's (an installation's off-host
    /// backups): every call goes there, path style; errors name `what`.
    pub fn parse_named(value: &str, what: &str) -> Result<Self, String> {
        let bad = || format!("{what}={value:?} is not http[s]://host[:port]");
        let rest = value
            .strip_prefix("http://")
            .or_else(|| value.strip_prefix("https://"))
            .ok_or_else(bad)?;
        let host = rest.strip_suffix('/').unwrap_or(rest);
        let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']');
        if host.is_empty() || !host.chars().all(ok) {
            return Err(bad());
        }
        Ok(Self {
            base: value[..value.len() - (rest.len() - host.len())].to_string(),
        })
    }

    /// `scheme://host[:port]`, without a trailing `/`.
    pub fn url(&self) -> &str {
        &self.base
    }

    /// The registry host the emulator answers ECR's `GetAuthorizationToken`
    /// with, as Floci names it: `<account>.dkr.ecr.<region>.localhost:<port>`
    /// (tools/verify/floci.sh).
    pub fn registry_host(&self, account: &str, region: &str) -> String {
        let host = self.base.split_once("://").map_or("", |(_, h)| h);
        let port = host.rsplit_once(':').map_or("", |(_, p)| p);
        let port = if port.is_empty() || port.ends_with(']') {
            String::new()
        } else {
            format!(":{port}")
        };
        format!("{account}.dkr.ecr.{region}.localhost{port}")
    }

    /// What the agent and `qsdk` say, loudly, whenever they run in it.
    pub fn warning(&self) -> String {
        format!(
            "DEVELOPMENT MODE: {VARIABLE} is set, every AWS call goes to {} with the \
             environment's credentials (no Roles Anywhere); never on a real installation",
            self.base
        )
    }
}

/// An [`Account`] for `region`: with [`VARIABLE`] set, at its endpoint
/// with the environment's credentials ([`Environment`]); otherwise with
/// `credentials`, at AWS's own endpoints. The endpoint is returned too.
pub fn account(
    region: &str,
    credentials: Box<dyn CredentialSource>,
    transport: Box<dyn Transport>,
) -> Result<(Account, Option<DevEndpoint>), String> {
    let dev = DevEndpoint::from_env()?;
    Ok((account_in(dev.clone(), region, credentials, transport), dev))
}

/// As [`account`], with the development endpoint given.
pub fn account_in(
    dev: Option<DevEndpoint>,
    region: &str,
    credentials: Box<dyn CredentialSource>,
    transport: Box<dyn Transport>,
) -> Account {
    match dev {
        Some(endpoint) => {
            Account::new(region, Box::new(Environment), transport).with_endpoint(Some(endpoint))
        }
        None => Account::new(region, credentials, transport),
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::client::{AwsError, Bucket};
    use crate::ecr::Ecr;
    use crate::fake::{FakeAws, Fixed};
    use crate::kms::Kms;

    const FLOCI: &str = "http://127.0.0.1:4566";

    fn dev_account(aws: &FakeAws) -> Rc<Account> {
        let account = Account::new("us-east-1", Box::new(Fixed), Box::new(aws.clone()));
        Rc::new(account.with_endpoint(Some(DevEndpoint::parse(FLOCI).unwrap())))
    }

    #[test]
    fn without_the_switch_the_account_is_awss_own() {
        let aws = FakeAws::default();
        let a = account_in(None, "us-east-1", Box::new(Fixed), Box::new(aws.clone()));
        assert_eq!(a.endpoint(), None);
        assert_eq!(a.service_url("kms"), "https://kms.us-east-1.amazonaws.com");
        let dev = DevEndpoint::parse(FLOCI).ok();
        let a = account_in(dev.clone(), "us-east-1", Box::new(Fixed), Box::new(aws));
        assert_eq!(a.endpoint(), dev.as_ref());
        assert_eq!(a.service_url("api.ecr"), FLOCI);
    }

    #[test]
    fn the_bucket_is_reached_path_style_at_the_endpoint() {
        let aws = FakeAws::default();
        aws.answer(
            "GET http://127.0.0.1:4566/releases/index/stable.json",
            200,
            b"{}",
        );
        aws.answer(
            "GET http://127.0.0.1:4566/releases/?list-type=2&prefix=index%2F",
            200,
            b"<ListBucketResult><Key>index/stable.json</Key></ListBucketResult>",
        );
        aws.answer("GET http://127.0.0.1:4566/releases/index/x.json", 403, b"");
        let bucket = Bucket::new(dev_account(&aws), "releases");
        assert_eq!(bucket.get("index/stable.json").unwrap(), b"{}");
        assert_eq!(bucket.list("index/").unwrap(), ["index/stable.json"]);
        assert_eq!(
            bucket.get("index/x.json").unwrap_err(),
            AwsError::Denied("GET s3://releases/index/x.json: 403 ".into())
        );
        let sent = aws.sent.borrow();
        let auth = sent[0].header("authorization").unwrap();
        assert!(auth.contains("/us-east-1/s3/aws4_request"), "{auth}");
    }

    #[test]
    fn kms_and_ecr_are_called_at_the_endpoint() {
        let aws = FakeAws::default();
        aws.answer(
            "POST http://127.0.0.1:4566/",
            200,
            br#"{"KeyId":"k","PublicKey":"AQID"}"#,
        );
        assert_eq!(
            Kms::new(dev_account(&aws), "alias/i").public_key().unwrap(),
            [1, 2, 3]
        );
        let aws = FakeAws::default();
        // Floci's answer: the registry over plain HTTP on a .localhost name.
        let token = "QVdTOnBhc3N3b3Jk"; // AWS:password
        let body = format!(
            r#"{{"authorizationData":[{{"authorizationToken":"{token}","proxyEndpoint":"http://000000000000.dkr.ecr.us-east-1.localhost:4566"}}]}}"#
        );
        aws.answer("POST http://127.0.0.1:4566/", 200, body.as_bytes());
        let auth = Ecr::new(dev_account(&aws)).authorization().unwrap();
        assert_eq!(auth.host, "000000000000.dkr.ecr.us-east-1.localhost:4566");
        assert_eq!(
            (auth.user.as_str(), auth.password.as_str()),
            ("AWS", "password")
        );
        let sent = aws.sent.borrow();
        assert!(sent[0]
            .header("authorization")
            .unwrap()
            .contains("/us-east-1/ecr/aws4_request"));
    }

    #[test]
    fn the_switch_is_off_unless_set_and_refuses_what_is_not_an_endpoint() {
        assert_eq!(DevEndpoint::from_value(None).unwrap(), None);
        assert_eq!(DevEndpoint::from_value(Some(" ")).unwrap(), None);
        let e = DevEndpoint::from_value(Some("http://127.0.0.1:4566/"))
            .unwrap()
            .unwrap();
        assert_eq!(e.url(), "http://127.0.0.1:4566");
        assert_eq!(
            DevEndpoint::parse("https://floci.test").unwrap().url(),
            "https://floci.test"
        );
        for bad in [
            "127.0.0.1:4566",
            "http://",
            "http://h/path",
            "http://u@h",
            "ftp://h",
        ] {
            let err = DevEndpoint::from_value(Some(bad)).unwrap_err();
            assert!(err.contains(VARIABLE), "{bad}: {err}");
        }
    }

    #[test]
    fn the_registry_host_is_the_emulators() {
        let e = DevEndpoint::parse("http://127.0.0.1:4566").unwrap();
        assert_eq!(
            e.registry_host("000000000000", "us-east-1"),
            "000000000000.dkr.ecr.us-east-1.localhost:4566"
        );
        let e = DevEndpoint::parse("http://floci").unwrap();
        assert_eq!(
            e.registry_host("1", "eu-west-1"),
            "1.dkr.ecr.eu-west-1.localhost"
        );
        assert!(e.warning().contains("DEVELOPMENT MODE"));
    }
}
