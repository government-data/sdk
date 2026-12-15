//! An installation as the publisher knows it (decision 0035): who it is
//! for, its code, its token (only the hash), the certificates issued, the
//! addresses it may download from, its download quota and whether it is
//! blocked.

use serde::{Deserialize, Serialize};

/// Where an installation stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Made; its token not used yet (or renewed).
    Pending,
    /// Its token gave a certificate.
    Issued,
    /// Revoked: no certificate, no token, no download.
    Revoked,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Issued => "issued",
            Self::Revoked => "revoked",
        }
    }
}

/// A certificate the service (or a person, offline) issued.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issued {
    /// Unix seconds.
    pub at: i64,
    /// The address the request came from (empty when signed offline).
    #[serde(default)]
    pub from: String,
    /// Hex, upper case, as `openssl x509 -serial` prints it.
    pub serial: String,
    /// SHA-256 of the key's DER SubjectPublicKeyInfo, hex.
    pub key_sha256: String,
    /// Unix seconds.
    pub not_after: i64,
    pub certificate_pem: String,
    /// The serial of the certificate whose holder asked for this one
    /// (`/v1/renew`); none when a token or a person gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewal_of: Option<String>,
    /// When `qsdk revoke` listed it (Unix seconds): it renews nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<i64>,
}

/// One use of the token: when and from where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Use {
    pub at: i64,
    pub from: String,
    /// `redeem` or `certificate`.
    pub what: String,
}

/// Downloads stopped until the month ends or the publisher lifts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// `YYYY-MM` (UTC) the block holds for.
    pub month: String,
    pub reason: String,
    pub since: i64,
}

/// The download quota per calendar month (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quota {
    /// Bytes read from the release bucket (index, packages, agents).
    pub bucket_bytes: u64,
    /// Image layers fetched from the registry.
    pub layers: u64,
}

impl Default for Quota {
    /// About ten full installs a month: a release's packages are well
    /// under 1 GB and its images a few hundred layers.
    fn default() -> Self {
        Self {
            bucket_bytes: 20 * 1024 * 1024 * 1024,
            layers: 3000,
        }
    }
}

/// One installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installation {
    pub id: String,
    /// Who it is for: the entity's name.
    pub entity: String,
    /// The entity's contact address (the only personal data kept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub domain: String,
    pub channel: String,
    /// The installation code (`qdc1-…`): what the token gives.
    pub code: String,
    pub status: Status,
    pub created: i64,
    /// Who made it (the publisher's AWS identity, when known).
    #[serde(default)]
    pub created_by: String,
    /// SHA-256 of the current token; empty once revoked.
    pub token_sha256: String,
    pub token_expires: i64,
    /// The token's uses, newest last (at most [`USES_KEPT`]).
    #[serde(default)]
    pub uses: Vec<Use>,
    /// Every certificate issued, newest last.
    #[serde(default)]
    pub certificates: Vec<Issued>,
    /// The addresses downloads may come from (CIDR). Empty: any.
    #[serde(default)]
    pub cidrs: Vec<String>,
    #[serde(default)]
    pub quota: Quota,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<Block>,
    /// A month whose quota block the publisher lifted (`YYYY-MM`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_lifted: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<i64>,
}

/// A [`Block`]'s month when the publisher blocked it until lifted.
pub const BLOCKED_ALWAYS: &str = "*";

/// Addresses learnt from the enrolment's own requests, at most.
pub const LEARNED_MAX: usize = 4;

/// How many uses of the token are kept.
pub const USES_KEPT: usize = 20;

impl Installation {
    /// The certificate in use: the newest.
    pub fn current(&self) -> Option<&Issued> {
        self.certificates.last()
    }

    /// Whether it may download in `month` (`YYYY-MM`): issued, not
    /// revoked, not blocked that month.
    pub fn may_download(&self, month: &str) -> bool {
        self.status == Status::Issued
            && !self
                .blocked
                .as_ref()
                .is_some_and(|b| b.month == month || b.month == BLOCKED_ALWAYS)
    }

    pub fn add_use(&mut self, at: i64, from: &str, what: &str) {
        self.uses.push(Use {
            at,
            from: from.into(),
            what: what.into(),
        });
        let extra = self.uses.len().saturating_sub(USES_KEPT);
        self.uses.drain(..extra);
    }

    /// Record `ip` as an address downloads may come from (at most
    /// [`LEARNED_MAX`] are learnt this way): every address the registration
    /// and the token's uses came from before the certificate. After it,
    /// only the publisher adds addresses.
    pub fn learn_address(&mut self, ip: &str) {
        if let Some(cidr) = host_cidr(ip) {
            if !self.cidrs.contains(&cidr) && self.cidrs.len() < LEARNED_MAX {
                self.cidrs.push(cidr);
            }
        }
    }
}

/// `ip` as a one-address CIDR (`/32` or `/128`), when it is an address.
pub fn host_cidr(ip: &str) -> Option<String> {
    match ip.parse::<std::net::IpAddr>().ok()? {
        std::net::IpAddr::V4(a) => Some(format!("{a}/32")),
        std::net::IpAddr::V6(a) => Some(format!("{a}/128")),
    }
}

/// A CIDR as IAM's `IpAddress` takes it, checked: an address and a prefix
/// length (a bare address is a host).
pub fn check_cidr(text: &str) -> Result<String, String> {
    let text = text.trim();
    let (addr, len) = match text.split_once('/') {
        Some((a, l)) => (a, Some(l)),
        None => (text, None),
    };
    let ip: std::net::IpAddr = addr
        .parse()
        .map_err(|_| format!("{text:?} is not an IP address or CIDR"))?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    let len = match len {
        Some(l) => l
            .parse::<u8>()
            .ok()
            .filter(|l| *l <= max)
            .ok_or_else(|| format!("{text:?}: the prefix length is 0 to {max}"))?,
        None => max,
    };
    if len < if ip.is_ipv4() { 8 } else { 16 } {
        return Err(format!(
            "{text:?} is too wide: an entity's egress is a few addresses"
        ));
    }
    Ok(format!("{ip}/{len}"))
}

/// The month (`YYYY-MM`, UTC) of a unix time.
pub fn month(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .map(|t| t.format("%Y-%m").to_string())
        .unwrap_or_default()
}

/// A unix time as people read it, UTC.
pub fn when(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn cidrs_are_checked_and_written_whole() {
        assert_eq!(check_cidr("203.0.113.7").unwrap(), "203.0.113.7/32");
        assert_eq!(check_cidr(" 203.0.113.0/24 ").unwrap(), "203.0.113.0/24");
        assert_eq!(check_cidr("2001:db8::1").unwrap(), "2001:db8::1/128");
        assert!(check_cidr("203.0.113.0/33").is_err());
        assert!(check_cidr("0.0.0.0/0").unwrap_err().contains("too wide"));
        assert!(check_cidr("example.org").is_err());
        assert_eq!(host_cidr("10.0.0.1").unwrap(), "10.0.0.1/32");
        assert_eq!(host_cidr("nope"), None);
    }

    #[test]
    fn months_and_uses() {
        assert_eq!(month(1_797_292_800), "2026-12");
        let mut i = sample();
        for n in 0..30 {
            i.add_use(n, "1.2.3.4", "redeem");
        }
        assert_eq!(i.uses.len(), USES_KEPT);
        assert_eq!(i.uses[0].at, 10);
        i.learn_address("198.51.100.4");
        i.learn_address("198.51.100.4");
        i.learn_address("198.51.100.5");
        assert_eq!(i.cidrs, ["198.51.100.4/32", "198.51.100.5/32"]);
        for n in 0..9 {
            i.learn_address(&format!("192.0.2.{n}"));
        }
        assert_eq!(i.cidrs.len(), LEARNED_MAX);
    }

    #[test]
    fn who_may_download() {
        let mut i = sample();
        assert!(!i.may_download("2026-12"));
        i.status = Status::Issued;
        assert!(i.may_download("2026-12"));
        i.blocked = Some(Block {
            month: "2026-12".into(),
            reason: "quota".into(),
            since: 0,
        });
        assert!(!i.may_download("2026-12"));
        assert!(i.may_download("2027-01"));
    }

    pub(crate) fn sample() -> Installation {
        Installation {
            id: "qd-01m9x3c23hm86drmntfeqqhp1s".into(),
            entity: "Entity".into(),
            contact: None,
            note: None,
            domain: "qd.test".into(),
            channel: "stable".into(),
            code: "qdc1-x".into(),
            status: Status::Pending,
            created: 0,
            created_by: String::new(),
            token_sha256: "ab".into(),
            token_expires: 100,
            uses: Vec::new(),
            certificates: Vec::new(),
            cidrs: Vec::new(),
            quota: Quota::default(),
            blocked: None,
            quota_lifted: None,
            revoked_at: None,
        }
    }
}
