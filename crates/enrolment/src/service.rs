//! The enrolment service's calls (decision 0035, `docs/enrolment-api.md`):
//! register, verify, redeem, certificate, and renew (`renew.rs`). Pure of transport: the HTTP
//! layer (Lambda or local server) gives the path, the body, the caller's
//! address and the time; the ports give the records, the CA, the mail and
//! the download gate.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use agent::code::{self, InstallationCode};

use crate::record::{check_cidr, month, Installation, Quota, Status};
use crate::store::{modify, Registration, Store};
use crate::token;

/// A certificate issued for a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedCert {
    pub serial: String,
    pub certificate_pem: String,
    /// Unix seconds.
    pub not_after: i64,
}

/// The installations' CA as the service uses it.
pub trait Issuer {
    /// A request's installation (its CN) and its key's SHA-256, once its
    /// signature and subject check.
    fn check(&self, csr_pem: &str) -> Result<(String, String), String>;
    /// Sign the request.
    fn issue(&self, csr_pem: &str) -> Result<IssuedCert, String>;
    /// A certificate presented by its holder (`/v1/renew`): issued by this
    /// CA and valid at `now`, and `signature` (DER) of `message` made with
    /// its key. Its installation, serial and key's SHA-256.
    fn presented(
        &self,
        certificate_pem: &str,
        message: &[u8],
        signature: &[u8],
        now: i64,
    ) -> Result<(String, String, String), String>;
}

/// Sends the registration's code.
pub trait Mailer {
    fn send(&self, to: &str, subject: &str, text: &str) -> Result<(), String>;
}

/// Writes who may download from where (the installation role's gate).
pub trait Gate {
    fn apply(&self, store: &dyn Store, now: i64) -> Result<(), String>;
}

/// The release origin every new installation's code names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub region: String,
    pub bucket: String,
    pub trust_anchor_arn: String,
    pub profile_arn: String,
    pub role_arn: String,
    pub channel: String,
    pub index_key_sha256: String,
}

impl Origin {
    /// A new installation's code for `domain`.
    pub fn code(&self, installation: &str, domain: &str) -> Result<InstallationCode, String> {
        let c = InstallationCode {
            v: code::FORMAT,
            installation: installation.into(),
            region: self.region.clone(),
            bucket: self.bucket.clone(),
            trust_anchor_arn: self.trust_anchor_arn.clone(),
            profile_arn: self.profile_arn.clone(),
            role_arn: self.role_arn.clone(),
            channel: self.channel.clone(),
            domain: domain.into(),
            index_key_sha256: self.index_key_sha256.clone(),
        };
        c.check()?;
        Ok(c)
    }
}

/// The limits that keep the open endpoints cheap to abuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Registrations per IP address and per e-mail address, per UTC day.
    pub registrations_per_day: u64,
    /// Refused tokens per IP address per hour.
    pub token_failures_per_hour: u64,
    /// Code: seconds and tries.
    pub code_seconds: i64,
    pub code_tries: u32,
    /// A self-registered token's life, seconds.
    pub token_seconds: i64,
    /// Renewals of one installation in 30 days.
    pub renewals_per_month: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            registrations_per_day: 5,
            token_failures_per_hour: 20,
            code_seconds: 600,
            code_tries: 5,
            token_seconds: 86_400,
            renewals_per_month: 3,
        }
    }
}

/// The service and its ports.
pub struct Service<'a> {
    pub store: &'a dyn Store,
    pub issuer: &'a dyn Issuer,
    pub mailer: &'a dyn Mailer,
    pub gate: &'a dyn Gate,
    pub origin: Origin,
    pub limits: Limits,
    /// Fills its buffer with random bytes.
    pub random: &'a dyn Fn(&mut [u8]),
}

impl std::fmt::Debug for Service<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

/// Who called, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub now: i64,
    pub ip: String,
}

/// An answer: its status and JSON body, and a line for the log (never a
/// token or a code).
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub body: Value,
    pub log: Value,
}

/// A refusal on its way to an [`Answer`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Refusal {
    pub(crate) status: u16,
    error: &'static str,
    message: String,
    extra: Option<(&'static str, Value)>,
}

pub(crate) fn refuse(status: u16, error: &'static str, message: impl Into<String>) -> Refusal {
    Refusal {
        status,
        error,
        message: message.into(),
        extra: None,
    }
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Refusal {
    refuse(
        503,
        "unavailable",
        format!("the service could not do it now: {e}"),
    )
}

pub(crate) type Outcome = Result<(Value, Value), Refusal>;

impl Service<'_> {
    /// Answer `POST path` with `body`.
    pub fn handle(&self, call: &Call, method: &str, path: &str, body: &[u8]) -> Answer {
        let route = path.trim_end_matches('/');
        let outcome = if method != "POST" {
            Err(refuse(405, "method_not_allowed", "POST only"))
        } else {
            match serde_json::from_slice::<Value>(body) {
                Err(_) => Err(refuse(400, "invalid_request", "the body is not JSON")),
                Ok(v) => match route {
                    "/v1/register" => self.register(call, &v),
                    "/v1/verify" => self.verify(call, &v),
                    "/v1/redeem" => self.token_call(call, &v, false),
                    "/v1/certificate" => self.token_call(call, &v, true),
                    "/v1/renew" => self.renew_call(call, &v),
                    _ => Err(refuse(404, "not_found", "no such call")),
                },
            }
        };
        match outcome {
            Ok((body, mut log)) => {
                log["route"] = json!(route);
                log["ip"] = json!(call.ip);
                log["status"] = json!(if route == "/v1/register" { 202 } else { 200 });
                Answer {
                    status: if route == "/v1/register" { 202 } else { 200 },
                    body,
                    log,
                }
            }
            Err(r) => {
                let mut body = json!({ "error": r.error, "message": r.message });
                if let Some((k, v)) = &r.extra {
                    body[*k] = v.clone();
                }
                Answer {
                    status: r.status,
                    log: json!({ "route": route, "ip": call.ip, "status": r.status, "error": r.error, "message": r.message }),
                    body,
                }
            }
        }
    }

    pub(crate) fn text<'v>(v: &'v Value, name: &str) -> Result<&'v str, Refusal> {
        v.get(name).and_then(Value::as_str).ok_or_else(|| {
            refuse(
                400,
                "invalid_request",
                format!("{name} is required (a string)"),
            )
        })
    }

    fn day(now: i64) -> String {
        month(now).replace('-', "")
            + &chrono::DateTime::from_timestamp(now, 0)
                .map(|t| t.format("%d").to_string())
                .unwrap_or_default()
    }

    fn register(&self, call: &Call, v: &Value) -> Outcome {
        let entity = Self::text(v, "entity")?.trim().to_string();
        let email = Self::text(v, "email")?.trim().to_ascii_lowercase();
        let domain = Self::text(v, "domain")?.trim().to_ascii_lowercase();
        let n = entity.chars().count();
        if !(2..=120).contains(&n) || entity.chars().any(char::is_control) {
            return Err(refuse(
                400,
                "invalid_entity",
                "the entity's name is 2 to 120 characters",
            ));
        }
        let email_domain = check_email(&email)
            .map_err(|m| refuse(400, "invalid_email", m))?
            .to_string();
        code::check_domain(&domain).map_err(|m| refuse(400, "invalid_domain", m))?;
        for (kind, value) in [
            ("email", email.as_str()),
            ("email-domain", &email_domain),
            ("ip", &call.ip),
        ] {
            if let Some(reason) = self.store.blocked(kind, value).map_err(internal)? {
                let mut r = refuse(
                    403,
                    "registration_blocked",
                    "registering from here or with this address is blocked by the publisher",
                );
                r.extra = Some(("reason", json!(reason)));
                return Err(r);
            }
        }
        let day = Self::day(call.now);
        let by_ip = self
            .store
            .bump(&format!("reg-ip#{}#{day}", call.ip))
            .map_err(internal)?;
        let by_mail = self
            .store
            .bump(&format!("reg-mail#{email}#{day}"))
            .map_err(internal)?;
        if by_ip.max(by_mail) > self.limits.registrations_per_day {
            return Err(refuse(
                429,
                "too_many_registrations",
                "too many registrations today from this address or for this e-mail: try again tomorrow",
            ));
        }
        let mut random = [0u8; 24];
        (self.random)(&mut random);
        let millis = u64::try_from(call.now).unwrap_or(0) * 1000;
        let id = code::new_id(millis, random[..10].try_into().map_err(internal)?).replacen(
            code::ID_PREFIX,
            "reg-",
            1,
        );
        let installation = code::new_id(millis, random[10..20].try_into().map_err(internal)?);
        let digits = u32::from_be_bytes(random[20..24].try_into().map_err(internal)?) % 1_000_000;
        let digits = format!("{digits:06}");
        let registration = Registration {
            id: id.clone(),
            installation: installation.clone(),
            entity: entity.clone(),
            email: email.clone(),
            domain: domain.clone(),
            code_sha256: code_hash(&id, &digits),
            expires: call.now + self.limits.code_seconds,
            tries: 0,
            from: call.ip.clone(),
            created: call.now,
            verified: false,
        };
        if !self
            .store
            .put_registration(&registration, 0)
            .map_err(internal)?
        {
            return Err(internal("the registration id was taken"));
        }
        let (subject, text) = code_mail(&entity, &domain, &digits, self.limits.code_seconds / 60);
        self.mailer.send(&email, &subject, &text).map_err(|e| {
            refuse(
                503,
                "mail_unavailable",
                format!("the code could not be sent: {e}"),
            )
        })?;
        Ok((
            json!({ "registration": id, "email": mask(&email), "expires_in": self.limits.code_seconds }),
            json!({ "event": "registered", "registration": id, "installation": installation, "entity": entity, "domain": domain }),
        ))
    }

    fn verify(&self, call: &Call, v: &Value) -> Outcome {
        let id = Self::text(v, "registration")?.trim().to_string();
        let typed: String = Self::text(v, "code")?
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect();
        let Some((mut r, rev)) = self.store.registration(&id).map_err(internal)? else {
            return Err(refuse(
                404,
                "registration_unknown",
                "no such registration: register again",
            ));
        };
        if r.verified {
            return Err(refuse(
                409,
                "registration_used",
                "this registration was verified already: register again",
            ));
        }
        if call.now > r.expires {
            return Err(refuse(
                410,
                "registration_expired",
                "the code expired: register again",
            ));
        }
        if r.tries >= self.limits.code_tries {
            return Err(refuse(
                429,
                "too_many_tries",
                "too many wrong codes: register again",
            ));
        }
        if code_hash(&id, &typed) != r.code_sha256 {
            r.tries += 1;
            if !self.store.put_registration(&r, rev).map_err(internal)? {
                return Err(internal("the registration changed meanwhile: try again"));
            }
            let left = self.limits.code_tries.saturating_sub(r.tries);
            if left == 0 {
                return Err(refuse(
                    429,
                    "too_many_tries",
                    "too many wrong codes: register again",
                ));
            }
            let mut refusal = refuse(400, "invalid_code", "that is not the code sent");
            refusal.extra = Some(("tries_left", json!(left)));
            return Err(refusal);
        }
        r.verified = true;
        if !self.store.put_registration(&r, rev).map_err(internal)? {
            return Err(refuse(
                409,
                "registration_used",
                "this registration was verified already: register again",
            ));
        }
        let code = self
            .origin
            .code(&r.installation, &r.domain)
            .map_err(internal)?;
        let token = self.new_token();
        let mut installation = Installation {
            id: r.installation.clone(),
            entity: r.entity.clone(),
            contact: Some(r.email.clone()),
            note: None,
            domain: r.domain.clone(),
            channel: self.origin.channel.clone(),
            code: code.encode().map_err(internal)?,
            status: Status::Pending,
            created: call.now,
            created_by: format!("registration {id}"),
            token_sha256: token::sha256(&token),
            token_expires: call.now + self.limits.token_seconds,
            uses: Vec::new(),
            certificates: Vec::new(),
            cidrs: Vec::new(),
            quota: Quota::default(),
            blocked: None,
            quota_lifted: None,
            revoked_at: None,
        };
        installation.learn_address(&r.from);
        installation.learn_address(&call.ip);
        installation.add_use(call.now, &call.ip, "verify");
        self.store.create(&installation).map_err(internal)?;
        Ok((
            json!({ "installation": installation.id, "token": token, "expires_in": self.limits.token_seconds }),
            json!({ "event": "verified", "registration": id, "installation": installation.id, "entity": installation.entity }),
        ))
    }

    fn new_token(&self) -> String {
        let mut random = [0u8; 12];
        (self.random)(&mut random);
        token::new_token(random)
    }

    /// `/v1/redeem` and `/v1/certificate`: the token's checks, then each.
    fn token_call(&self, call: &Call, v: &Value, certificate: bool) -> Outcome {
        let hour = format!(
            "{}{}",
            Self::day(call.now),
            chrono::DateTime::from_timestamp(call.now, 0)
                .map(|t| t.format("%H").to_string())
                .unwrap_or_default()
        );
        let counter = format!("tok-ip#{}#{hour}", call.ip);
        if self.store.count(&counter).map_err(internal)? >= self.limits.token_failures_per_hour {
            return Err(refuse(
                429,
                "too_many_attempts",
                "too many refused tokens from this address: wait an hour",
            ));
        }
        let outcome = self.token_checked(call, v, certificate);
        if let Err(r) = &outcome {
            if matches!(
                r.error,
                "invalid_token" | "token_unknown" | "token_expired" | "token_used"
            ) {
                self.store.bump(&counter).map_err(internal)?;
            }
        }
        outcome
    }

    fn token_checked(&self, call: &Call, v: &Value, certificate: bool) -> Outcome {
        let canonical = token::normalize(Self::text(v, "token")?)
            .map_err(|m| refuse(400, "invalid_token", m))?;
        let hash = token::sha256(&canonical);
        let unknown = || {
            refuse(
                404,
                "token_unknown",
                "no installation has this token (a newer one replaced it?)",
            )
        };
        let id = self
            .store
            .by_token(&hash)
            .map_err(internal)?
            .ok_or_else(unknown)?;
        let (installation, _) = self.store.get(&id).map_err(internal)?.ok_or_else(unknown)?;
        if installation.token_sha256 != hash {
            return Err(unknown());
        }
        if installation.status == Status::Revoked {
            return Err(refuse(
                403,
                "installation_revoked",
                "this installation was revoked",
            ));
        }
        if certificate {
            self.certificate(call, v, installation, &hash)
        } else {
            self.redeem(call, installation, &hash)
        }
    }

    fn redeem(&self, call: &Call, installation: Installation, hash: &str) -> Outcome {
        if call.now > installation.token_expires {
            return Err(refuse(
                410,
                "token_expired",
                "the token expired: ask for a new one",
            ));
        }
        let updated = modify(self.store, &installation.id, |i| {
            if i.token_sha256 != hash {
                return Ok(false);
            }
            i.add_use(call.now, &call.ip, "redeem");
            if i.status == Status::Pending {
                i.learn_address(&call.ip);
            }
            Ok(true)
        })
        .map_err(internal)?;
        let code = InstallationCode::decode(&updated.code).map_err(internal)?;
        Ok((
            json!({
                "installation": updated.id,
                "code": updated.code,
                "domain": code.domain,
                "channel": code.channel,
                "index_key_sha256": code.index_key_sha256,
            }),
            json!({ "event": "redeemed", "installation": updated.id, "entity": updated.entity }),
        ))
    }

    fn certificate(
        &self,
        call: &Call,
        v: &Value,
        installation: Installation,
        hash: &str,
    ) -> Outcome {
        let csr = Self::text(v, "csr")?;
        let (cn, key) = self
            .issuer
            .check(csr)
            .map_err(|m| refuse(400, "invalid_csr", m))?;
        if cn != installation.id {
            return Err(refuse(
                400,
                "invalid_csr",
                format!(
                    "the request names installation {cn}; the token is {}'s",
                    installation.id
                ),
            ));
        }
        let same_key = |i: &Installation| {
            i.status == Status::Issued
                && i.token_sha256 == hash
                && i.current().is_some_and(|c| c.key_sha256 == key)
        };
        if same_key(&installation) {
            return Ok(answer_certificate(&installation, "certificate_again"));
        }
        if installation.status == Status::Issued {
            return Err(refuse(
                409,
                "token_used",
                "this token gave its certificate to another key",
            ));
        }
        if call.now > installation.token_expires {
            return Err(refuse(
                410,
                "token_expired",
                "the token expired: ask for a new one",
            ));
        }
        let issued = self
            .issuer
            .issue(csr)
            .map_err(|m| refuse(400, "invalid_csr", m))?;
        let mut lost = false;
        let updated = modify(self.store, &installation.id, |i| {
            if same_key(i) {
                return Ok(false);
            }
            if i.status != Status::Pending || i.token_sha256 != hash {
                lost = true;
                return Ok(false);
            }
            lost = false;
            i.status = Status::Issued;
            i.learn_address(&call.ip);
            i.add_use(call.now, &call.ip, "certificate");
            i.certificates.push(crate::record::Issued {
                at: call.now,
                from: call.ip.clone(),
                serial: issued.serial.clone(),
                key_sha256: key.clone(),
                not_after: issued.not_after,
                certificate_pem: issued.certificate_pem.clone(),
                ..Default::default()
            });
            Ok(true)
        })
        .map_err(internal)?;
        if same_key(&updated) && updated.current().is_some_and(|c| c.serial != issued.serial) {
            // Another request with the same key got there first: its certificate.
            return Ok(answer_certificate(&updated, "certificate_again"));
        }
        if lost {
            return Err(refuse(
                409,
                "token_used",
                "this token gave its certificate to another key",
            ));
        }
        self.store
            .put_serial(&issued.serial, &updated.id)
            .map_err(internal)?;
        let mut log = answer_certificate(&updated, "certificate").1;
        if let Err(e) = self.gate.apply(self.store, call.now) {
            log["gate_error"] = json!(e);
        }
        Ok((answer_certificate(&updated, "certificate").0, log))
    }
}

pub(crate) fn answer_certificate(i: &Installation, event: &str) -> (Value, Value) {
    let c = i.current().cloned().unwrap_or_default();
    let not_after = chrono::DateTime::from_timestamp(c.not_after, 0)
        .map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default();
    (
        json!({ "installation": i.id, "certificate": c.certificate_pem, "serial": c.serial, "not_after": not_after }),
        json!({ "event": event, "installation": i.id, "entity": i.entity, "serial": c.serial }),
    )
}

fn code_hash(registration: &str, code: &str) -> String {
    hex::encode(Sha256::digest(format!("{registration}:{code}").as_bytes()))
}

/// An address's domain, once the address looks like one.
pub fn check_email(email: &str) -> Result<&str, String> {
    let bad = || format!("{email:?} is not an e-mail address");
    if email.len() > 254 || email.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad());
    }
    let (local, domain) = email.rsplit_once('@').ok_or_else(bad)?;
    if local.is_empty() || local.len() > 64 || local.contains('@') || !domain.contains('.') {
        return Err(bad());
    }
    code::check_domain(domain).map_err(|_| bad())?;
    Ok(domain)
}

/// `t***@example.org`.
pub fn mask(email: &str) -> String {
    match email.split_once('@') {
        Some((local, domain)) => {
            let first: String = local.chars().take(1).collect();
            format!("{first}***@{domain}")
        }
        None => "***".into(),
    }
}

fn code_mail(entity: &str, domain: &str, code: &str, minutes: i64) -> (String, String) {
    (
        format!("Código de verificación / Verification code: {code}"),
        format!(
            "Su código de verificación para instalar Government Data ({entity}, {domain}) es:\n\n    {code}\n\n\
             Escríbalo en el instalador. Vence en {minutes} minutos. Si usted no está instalando la plataforma, ignore este correo.\n\n\
             ---\n\n\
             Your verification code to install Government Data ({entity}, {domain}) is:\n\n    {code}\n\n\
             Type it in the installer. It expires in {minutes} minutes. If you are not installing the platform, ignore this e-mail.\n"
        ),
    )
}

/// The addresses of a request to add, checked.
pub fn checked_cidrs(list: &[String]) -> Result<Vec<String>, String> {
    list.iter().map(|c| check_cidr(c)).collect()
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
