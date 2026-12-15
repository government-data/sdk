//! The service's settings, from its environment (Terraform writes them on
//! the Lambda; `serve` reads the same names).

use std::rc::Rc;

use aws_client::client::Account;
use aws_client::dynamodb::Table;
use aws_client::kms::Kms;
use aws_client::query::{Ses, Topic};
use enrolment::service::{Gate, Limits, Mailer, Origin};
use enrolment::store::{Dynamo, Memory, Store};
use sdk_cli::pki::{Ca, KmsKey, LocalKey};

use crate::ports::{CaIssuer, IamGate, LogMailer, NoGate, SesMailer};

/// Everything the handlers need, built once per process.
pub(crate) struct Context {
    pub(crate) store: Box<dyn Store>,
    pub(crate) issuer: CaIssuer,
    pub(crate) mailer: Box<dyn Mailer>,
    pub(crate) gate: Box<dyn Gate>,
    pub(crate) origin: Origin,
    pub(crate) limits: Limits,
    pub(crate) account: Rc<Account>,
    /// The installation role's name (CloudTrail's sessions).
    pub(crate) role_name: String,
    pub(crate) alerts: Option<Topic>,
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn required(name: &str) -> Result<String, String> {
    var(name).ok_or_else(|| format!("{name} is not set"))
}

impl Context {
    /// From the environment. `memory`: records in memory (development).
    pub(crate) fn from_env(memory: bool) -> Result<Self, String> {
        let region = var("AWS_REGION").unwrap_or_else(|| "us-east-1".into());
        let (account, dev) = aws_client::dev::account(
            &region,
            Box::new(aws_client::credentials::Environment),
            Box::new(aws_client::http::Https::default()),
        )?;
        if let Some(dev) = dev {
            eprintln!("warning: {}", dev.warning());
        }
        let account = Rc::new(account);
        let store: Box<dyn Store> = if memory {
            Box::new(Memory::default())
        } else {
            Box::new(Dynamo {
                table: Table::new(account.clone(), &required("QD_ENROL_TABLE")?),
            })
        };
        let ca_pem = match (var("QD_ENROL_CA_CERT"), var("QD_ENROL_CA_CERT_FILE")) {
            (Some(pem), _) => pem,
            (None, Some(file)) => {
                std::fs::read_to_string(&file).map_err(|e| format!("{file}: {e}"))?
            }
            (None, None) => return Err("QD_ENROL_CA_CERT (or _FILE) is not set".into()),
        };
        let ca = match (var("QD_ENROL_CA_KMS_KEY"), var("QD_ENROL_CA_KEY_FILE")) {
            (Some(key), _) => Ca::from_pem(
                &ca_pem,
                Box::new(KmsKey::open(Kms::new(account.clone(), &key))?),
            )?,
            (None, Some(file)) => {
                let pem = std::fs::read_to_string(&file).map_err(|e| format!("{file}: {e}"))?;
                Ca::from_pem(
                    &ca_pem,
                    Box::new(LocalKey(sdk_cli::pki::signing_key_from_pem(&pem)?)),
                )?
            }
            (None, None) => return Err("QD_ENROL_CA_KMS_KEY is not set".into()),
        };
        let days = var("QD_ENROL_CERT_DAYS")
            .map(|d| {
                d.parse::<u32>()
                    .map_err(|_| "QD_ENROL_CERT_DAYS is a number")
            })
            .transpose()?;
        let role_arn = required("QD_ENROL_ROLE_ARN")?;
        let mailer: Box<dyn Mailer> = match var("QD_ENROL_MAIL_FROM").as_deref() {
            None | Some("log") => Box::new(LogMailer),
            Some(from) => Box::new(SesMailer(Ses::new(account.clone(), from))),
        };
        let gate: Box<dyn Gate> = if var("QD_ENROL_GATE").as_deref() == Some("off") {
            Box::new(NoGate)
        } else {
            let iam_account = if region == "us-east-1" {
                account.clone()
            } else {
                Rc::new(
                    aws_client::dev::account(
                        "us-east-1",
                        Box::new(aws_client::credentials::Environment),
                        Box::new(aws_client::http::Https::default()),
                    )?
                    .0,
                )
            };
            Box::new(IamGate::new(iam_account, &role_arn, ca.common_name()?)?)
        };
        let role_name = role_arn.rsplit('/').next().unwrap_or_default().to_string();
        let origin = Origin {
            region: region.clone(),
            bucket: required("QD_ENROL_BUCKET")?,
            trust_anchor_arn: required("QD_ENROL_TRUST_ANCHOR_ARN")?,
            profile_arn: required("QD_ENROL_PROFILE_ARN")?,
            role_arn,
            channel: var("QD_ENROL_CHANNEL").unwrap_or_else(|| "stable".into()),
            index_key_sha256: match var("QD_ENROL_INDEX_KEY_SHA256") {
                Some(sha) => sha,
                // Terraform has the index key's PEM, not its DER's digest.
                None => enrolment::index_key_sha256(&required("QD_ENROL_INDEX_KEY_PEM")?)
                    .map_err(|e| format!("QD_ENROL_INDEX_KEY_PEM: {e}"))?,
            },
        };
        let alerts = var("QD_ENROL_ALERT_TOPIC").map(|arn| Topic::new(account.clone(), &arn));
        Ok(Self {
            store,
            issuer: CaIssuer { ca, days },
            mailer,
            gate,
            origin,
            limits: Limits::default(),
            account,
            role_name,
            alerts,
        })
    }
}
