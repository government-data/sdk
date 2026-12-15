//! The installations' download gate (decision 0035): an inline policy of
//! the installation role, written from the records, that denies
//!
//! - every installation not allowed to download this month (not issued,
//!   revoked, or blocked: over its quota or by the publisher), by the
//!   certificate's CN that Roles Anywhere passes as the principal tag
//!   `x509Subject/CN`;
//! - an allowed installation's requests from outside its addresses
//!   (`aws:SourceIp`): S3 reads and ECR calls made by the server itself.
//!
//! Only sessions of certificates the enrolment CA signed (principal tag
//! `x509Issuer/CN` = its CN): installations enrolled by another CA the
//! role trusts (the offline one) are outside the gate and are stopped by
//! that CA's CRL. The enrolment CA's CN must be its own. An allowed
//! installation's addresses hold by its id, whichever CA signed it.
//!
//! IAM policy variables do not work in `IpAddress` conditions, so each
//! installation is one statement. The role's inline policies share 10,240
//! characters; the gate keeps under [`MAX_CHARS`], about 40 installations.

use serde_json::{json, Value};

use crate::record::Installation;

/// The inline policy's name on the installation role.
pub const POLICY_NAME: &str = "installations-gate";
/// The gate's own share of the role's inline policy size.
pub const MAX_CHARS: usize = 8000;
/// The principal tag Roles Anywhere sets from the certificate's CN.
const CN: &str = "aws:PrincipalTag/x509Subject/CN";
/// The principal tag Roles Anywhere sets from the issuer's CN.
const ISSUER: &str = "aws:PrincipalTag/x509Issuer/CN";

/// The policy document, compact JSON, or why it does not fit. `issuer`:
/// the enrolment CA's CN.
pub fn policy(installations: &[Installation], month: &str, issuer: &str) -> Result<String, String> {
    if issuer.trim().is_empty() {
        return Err("the download gate needs the enrolment CA's CN".into());
    }
    let mut allowed: Vec<&Installation> = installations
        .iter()
        .filter(|i| i.may_download(month))
        .collect();
    allowed.sort_by(|a, b| a.id.cmp(&b.id));
    let ids: Vec<&str> = allowed.iter().map(|i| i.id.as_str()).collect();
    let mut deny_others = json!({
        "Sid": "OnlyAllowedInstallations",
        "Effect": "Deny",
        "Action": "*",
        "Resource": "*",
        "Condition": { "StringEquals": { ISSUER: issuer } },
    });
    if !ids.is_empty() {
        deny_others["Condition"]["StringNotEquals"] = json!({ CN: ids });
    }
    let mut statements = vec![deny_others];
    for (n, i) in allowed.iter().enumerate() {
        if i.cidrs.is_empty() {
            continue;
        }
        statements.push(json!({
            "Sid": format!("From{n}"),
            "Effect": "Deny",
            "Action": "*",
            "Resource": "*",
            "Condition": {
                "StringEquals": { CN: i.id },
                "NotIpAddress": { "aws:SourceIp": i.cidrs },
            },
        }));
    }
    let doc = serde_json::to_string(&json!({ "Version": "2012-10-17", "Statement": statements }))
        .map_err(|e| e.to_string())?;
    if doc.len() > MAX_CHARS {
        return Err(format!(
            "the download gate needs {} characters, more than the {MAX_CHARS} an inline policy may take: \
             revoke unused installations, or move the gate to managed policies",
            doc.len()
        ));
    }
    Ok(doc)
}

/// The installations a policy lets download, read back (for `qsdk`).
pub fn allowed(doc: &str) -> Vec<String> {
    let v: Value = serde_json::from_str(doc).unwrap_or_default();
    v["Statement"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["Sid"] == "OnlyAllowedInstallations")
        .and_then(|s| s["Condition"]["StringNotEquals"][CN].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Block, Status};

    const ISS: &str = "government-data enrolment CA";

    fn one(id: &str, status: Status, cidrs: &[&str]) -> Installation {
        let mut i = crate::record::tests::sample();
        i.id = id.into();
        i.status = status;
        i.cidrs = cidrs.iter().map(|c| c.to_string()).collect();
        i
    }

    #[test]
    fn nobody_allowed_denies_everything() {
        let doc = policy(&[one("qd-a", Status::Pending, &[])], "2026-12", ISS).unwrap();
        let v: Value = serde_json::from_str(&doc).unwrap();
        assert_eq!(v["Statement"].as_array().unwrap().len(), 1);
        // Every session of the enrolment CA's certificates, none of another CA's.
        assert_eq!(
            v["Statement"][0]["Condition"],
            json!({ "StringEquals": { ISSUER: ISS } })
        );
        assert!(policy(&[], "2026-12", " ").is_err());
        assert!(allowed(&doc).is_empty());
    }

    #[test]
    fn issued_ones_are_allowed_from_their_addresses() {
        let mut blocked = one("qd-c", Status::Issued, &["192.0.2.1/32"]);
        blocked.blocked = Some(Block {
            month: "2026-12".into(),
            reason: "quota".into(),
            since: 0,
        });
        let all = [
            one(
                "qd-b",
                Status::Issued,
                &["198.51.100.0/24", "203.0.113.9/32"],
            ),
            one("qd-a", Status::Issued, &[]),
            blocked,
            one("qd-d", Status::Revoked, &["192.0.2.2/32"]),
        ];
        let doc = policy(&all, "2026-12", ISS).unwrap();
        assert_eq!(allowed(&doc), ["qd-a", "qd-b"]);
        let v: Value = serde_json::from_str(&doc).unwrap();
        let s = v["Statement"].as_array().unwrap();
        assert_eq!(s.len(), 2, "qd-a has no addresses: no statement");
        assert_eq!(s[1]["Condition"]["StringEquals"][CN], "qd-b");
        assert_eq!(s[0]["Condition"]["StringEquals"][ISSUER], ISS);
        assert_eq!(
            s[1]["Condition"]["NotIpAddress"]["aws:SourceIp"][1],
            "203.0.113.9/32"
        );
        // Next month the quota block no longer holds.
        assert_eq!(
            allowed(&policy(&all, "2027-01", ISS).unwrap()),
            ["qd-a", "qd-b", "qd-c"]
        );
    }

    #[test]
    fn too_many_is_said() {
        let all: Vec<Installation> = (0..80)
            .map(|n| {
                one(
                    &format!("qd-01m9x3c23hm86drmntfeqq{n:04}"),
                    Status::Issued,
                    &["192.0.2.1/32"],
                )
            })
            .collect();
        assert!(policy(&all, "2026-12", ISS)
            .unwrap_err()
            .contains("characters"));
        let fits = (1..80)
            .take_while(|n| policy(&all[..*n], "2026-12", ISS).is_ok())
            .count();
        assert!(fits >= 30, "{fits}");
    }
}
