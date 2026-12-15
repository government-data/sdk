//! The service's ports, made real: the CA in KMS (or a key file in
//! development), SES (or the log), the installation role's gate in IAM.

use std::rc::Rc;

use aws_client::client::Account;
use aws_client::query::{Iam, Ses};
use enrolment::gate;
use enrolment::record::month;
use enrolment::service::{Gate, IssuedCert, Issuer, Mailer};
use enrolment::store::Store;
use sdk_cli::pki::Ca;

/// The installations' CA and how long it signs for.
pub(crate) struct CaIssuer {
    pub(crate) ca: Ca,
    pub(crate) days: Option<u32>,
}

impl std::fmt::Debug for CaIssuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaIssuer").field("ca", &self.ca).finish()
    }
}

impl Issuer for CaIssuer {
    fn check(&self, csr: &str) -> Result<(String, String), String> {
        let (installation, key) = sdk_cli::sign::check_request(csr)?;
        Ok((installation, sdk_cli::sign::key_sha256(&key)?))
    }

    fn presented(
        &self,
        certificate_pem: &str,
        message: &[u8],
        signature: &[u8],
        now: i64,
    ) -> Result<(String, String, String), String> {
        let p = sdk_cli::sign::check_presented(&self.ca, certificate_pem, message, signature, now)?;
        Ok((p.installation, p.serial, sdk_cli::sign::key_sha256(&p.key)?))
    }

    fn issue(&self, csr: &str) -> Result<IssuedCert, String> {
        let days = sdk_cli::sign::days_or_default(&self.ca, self.days);
        let signed = sdk_cli::sign::sign(&self.ca, csr, days)?;
        Ok(IssuedCert {
            serial: signed.serial,
            certificate_pem: signed.certificate_pem,
            not_after: signed.not_after,
        })
    }
}

/// The codes by SES.
#[derive(Debug)]
pub(crate) struct SesMailer(pub Ses);

impl Mailer for SesMailer {
    fn send(&self, to: &str, subject: &str, text: &str) -> Result<(), String> {
        self.0.send(to, subject, text).map_err(|e| e.to_string())
    }
}

/// Development: the mail written to standard error, code included.
#[derive(Debug)]
pub(crate) struct LogMailer;

impl Mailer for LogMailer {
    fn send(&self, to: &str, subject: &str, text: &str) -> Result<(), String> {
        eprintln!("mail to {to}: {subject}\n{text}");
        Ok(())
    }
}

/// The gate written as the installation role's inline policy.
#[derive(Debug)]
pub(crate) struct IamGate {
    pub(crate) iam: Iam,
    pub(crate) role: String,
    /// The enrolment CA's CN: the gate holds its certificates only.
    pub(crate) issuer: String,
}

impl IamGate {
    /// `role_arn`'s role, through IAM's global endpoint (signed for
    /// us-east-1 whatever `account`'s region).
    pub(crate) fn new(
        account: Rc<Account>,
        role_arn: &str,
        issuer: String,
    ) -> Result<Self, String> {
        let role = role_arn
            .rsplit_once(":role/")
            .map(|(_, r)| r.rsplit('/').next().unwrap_or(r).to_string())
            .ok_or_else(|| format!("{role_arn} is not a role's ARN"))?;
        Ok(Self {
            iam: Iam::new(account),
            role,
            issuer,
        })
    }
}

impl Gate for IamGate {
    fn apply(&self, store: &dyn Store, now: i64) -> Result<(), String> {
        let doc = gate::policy(&store.list()?, &month(now), &self.issuer)?;
        self.iam
            .put_role_policy(&self.role, gate::POLICY_NAME, &doc)
            .map_err(|e| e.to_string())
    }
}

/// Development without IAM: nothing written.
#[derive(Debug)]
pub(crate) struct NoGate;

impl Gate for NoGate {
    fn apply(&self, _: &dyn Store, _: i64) -> Result<(), String> {
        Ok(())
    }
}
