//! `/v1/renew` (decision 0035): an installation's agent renews its
//! certificate before it ends, with a new key, proving who it is with the
//! certificate it holds and a signature of that certificate's key over
//! the purpose, the installation, the time and the new request's SHA-256
//! (`agent::enrol_renew::proof_message`). The certificate must be the
//! enrolment CA's, valid now, one of the installation's in the records and
//! not revoked; the installation not revoked. The same new key asked again
//! gets the certificate already issued for it.

use base64::Engine;
use serde_json::{json, Value};

use crate::record::{Installation, Issued, Status};
use crate::service::{internal, refuse, Call, Outcome, Refusal, Service};
use crate::store::modify;

/// How far the request's time may be from the service's, seconds.
pub(crate) const CLOCK_SECS: i64 = 300;

fn answer(i: &Installation, c: &Issued, event: &str) -> (Value, Value) {
    let not_after = chrono::DateTime::from_timestamp(c.not_after, 0)
        .map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default();
    (
        json!({ "installation": i.id, "certificate": c.certificate_pem, "serial": c.serial, "not_after": not_after }),
        json!({ "event": event, "installation": i.id, "entity": i.entity, "serial": c.serial, "renewal_of": c.renewal_of }),
    )
}

impl Service<'_> {
    /// Refused proofs count against the caller's address as refused tokens do.
    pub(crate) fn renew_call(&self, call: &Call, v: &Value) -> Outcome {
        let counter = format!(
            "tok-ip#{}#{}",
            call.ip,
            chrono::DateTime::from_timestamp(call.now, 0)
                .map(|t| t.format("%Y%m%d%H").to_string())
                .unwrap_or_default()
        );
        if self.store.count(&counter).map_err(internal)? >= self.limits.token_failures_per_hour {
            return Err(refuse(
                429,
                "too_many_attempts",
                "too many refused requests from this address: wait an hour",
            ));
        }
        let outcome = self.renew(call, v);
        if let Err(Refusal { status: 403, .. }) = &outcome {
            self.store.bump(&counter).map_err(internal)?;
        }
        outcome
    }

    fn renew(&self, call: &Call, v: &Value) -> Outcome {
        let certificate = Self::text(v, "certificate")?;
        let csr = Self::text(v, "csr")?;
        let signature = base64::engine::general_purpose::STANDARD
            .decode(Self::text(v, "signature")?)
            .map_err(|_| refuse(400, "invalid_request", "signature is base64 (DER)"))?;
        let time = v["time"]
            .as_i64()
            .ok_or_else(|| refuse(400, "invalid_request", "time is required (Unix seconds)"))?;
        if (time - call.now).abs() > CLOCK_SECS {
            return Err(refuse(
                400,
                "clock",
                "time is more than 5 minutes from the service's: set this server's clock (NTP)",
            ));
        }
        let (cn, new_key) = self
            .issuer
            .check(csr)
            .map_err(|m| refuse(400, "invalid_csr", m))?;
        let message = agent::enrol_renew::proof_message(&cn, time, csr);
        let (id, serial, old_key) = self
            .issuer
            .presented(certificate, message.as_bytes(), &signature, call.now)
            .map_err(|m| refuse(403, "invalid_proof", m))?;
        if id != cn {
            return Err(refuse(
                400,
                "invalid_csr",
                format!("the request names installation {cn}; the certificate is {id}'s"),
            ));
        }
        if new_key == old_key {
            return Err(refuse(400, "same_key", "a renewal needs a new key"));
        }
        let (installation, _) = self.store.get(&id).map_err(internal)?.ok_or_else(|| {
            refuse(
                403,
                "certificate_unknown",
                "no installation has this certificate",
            )
        })?;
        self.renewable(&installation, &serial, call.now)?;
        if let Some(c) = installation
            .certificates
            .iter()
            .find(|c| c.key_sha256 == new_key)
        {
            return Ok(answer(&installation, c, "renewed_again"));
        }
        let issued = self
            .issuer
            .issue(csr)
            .map_err(|m| refuse(400, "invalid_csr", m))?;
        let mut refused = None;
        let updated = modify(self.store, &id, |i| {
            if i.certificates.iter().any(|c| c.key_sha256 == new_key) {
                return Ok(false);
            }
            if let Err(r) = self.renewable(i, &serial, call.now) {
                refused = Some(r);
                return Ok(false);
            }
            refused = None;
            i.add_use(call.now, &call.ip, "renew");
            i.certificates.push(Issued {
                at: call.now,
                from: call.ip.clone(),
                serial: issued.serial.clone(),
                key_sha256: new_key.clone(),
                not_after: issued.not_after,
                certificate_pem: issued.certificate_pem.clone(),
                renewal_of: Some(serial.clone()),
                revoked_at: None,
            });
            Ok(true)
        })
        .map_err(internal)?;
        if let Some(r) = refused {
            return Err(r);
        }
        let c = updated
            .certificates
            .iter()
            .find(|c| c.key_sha256 == new_key)
            .ok_or_else(|| internal("the renewal was not recorded"))?;
        if c.serial != issued.serial {
            return Ok(answer(&updated, c, "renewed_again"));
        }
        self.store
            .put_serial(&issued.serial, &id)
            .map_err(internal)?;
        Ok(answer(&updated, c, "renewed"))
    }

    /// Whether `serial`'s holder may renew `i` now.
    fn renewable(&self, i: &Installation, serial: &str, now: i64) -> Result<(), Refusal> {
        if i.status == Status::Revoked {
            return Err(refuse(
                403,
                "installation_revoked",
                "this installation was revoked",
            ));
        }
        let held = i
            .certificates
            .iter()
            .find(|c| c.serial == serial)
            .ok_or_else(|| {
                refuse(
                    403,
                    "certificate_unknown",
                    "the installation's records do not have this certificate",
                )
            })?;
        if held.revoked_at.is_some() {
            return Err(refuse(
                403,
                "certificate_revoked",
                "this certificate was revoked",
            ));
        }
        let recent = i
            .certificates
            .iter()
            .filter(|c| c.renewal_of.is_some() && now - c.at < 30 * 86_400)
            .count();
        if recent >= self.limits.renewals_per_month {
            return Err(refuse(
                429,
                "too_many_renewals",
                "this installation was renewed too often in 30 days: ask the publisher",
            ));
        }
        Ok(())
    }
}
