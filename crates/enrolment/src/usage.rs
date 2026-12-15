//! Downloads per installation (decision 0035), read from the account's
//! CloudTrail log files: S3 `GetObject` data events on the release bucket
//! (with `bytesTransferredOut`) and ECR's `BatchGetImage` and
//! `GetDownloadUrlForLayer` (management events) made by the installation
//! role. Roles Anywhere names each session by its certificate's serial, so
//! a session's serial gives the installation. Each month's total is checked
//! against the installation's quota; over it, the installation is blocked
//! until the month ends.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::record::{month, Block};
use crate::store::{modify, Store, Usage};

/// What one log file says, per (serial, month).
pub type Seen = BTreeMap<(String, String), Usage>;

/// The usage in a CloudTrail log file (`{"Records": […]}`) of sessions of
/// the role `role_name`, reading the bucket `bucket`.
pub fn read_log(json: &[u8], role_name: &str, bucket: &str) -> Result<Seen, String> {
    let v: Value =
        serde_json::from_slice(json).map_err(|e| format!("not a CloudTrail log: {e}"))?;
    let mut seen = Seen::new();
    let marker = format!(":assumed-role/{role_name}/");
    for r in v["Records"].as_array().into_iter().flatten() {
        if r.get("errorCode").is_some_and(|e| !e.is_null()) {
            continue;
        }
        let Some(serial) = r["userIdentity"]["arn"]
            .as_str()
            .and_then(|a| a.split_once(&marker))
            .map(|(_, s)| s.to_ascii_uppercase())
        else {
            continue;
        };
        let Some(at) = r["eventTime"]
            .as_str()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.timestamp())
        else {
            continue;
        };
        let mut u = Usage::default();
        let params = &r["requestParameters"];
        match (r["eventSource"].as_str(), r["eventName"].as_str()) {
            (Some("s3.amazonaws.com"), Some("GetObject")) if params["bucketName"] == bucket => {
                u.bucket_objects = 1;
                u.bucket_bytes = r["additionalEventData"]["bytesTransferredOut"]
                    .as_f64()
                    .map_or(0, |b| b as u64);
                let key = params["key"].as_str().unwrap_or_default();
                if !key.starts_with("index/") {
                    u.pulled
                        .insert(key.split('/').take(3).collect::<Vec<_>>().join("/"));
                }
            }
            (Some("ecr.amazonaws.com"), Some("BatchGetImage")) => {
                let repo = params["repositoryName"].as_str().unwrap_or_default();
                for id in params["imageIds"].as_array().into_iter().flatten() {
                    u.manifests += 1;
                    let tag = id["imageTag"]
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| {
                            id["imageDigest"]
                                .as_str()
                                .map(|d| d.chars().take(19).collect())
                        })
                        .unwrap_or_default();
                    u.pulled.insert(format!("{repo}:{tag}"));
                }
            }
            (Some("ecr.amazonaws.com"), Some("GetDownloadUrlForLayer")) => u.layers = 1,
            _ => continue,
        }
        if let Some(ip) = r["sourceIPAddress"].as_str() {
            u.addresses.insert(ip.into(), at);
        }
        u.last_seen = at;
        seen.entry((serial, month(at))).or_default().add(&u);
    }
    Ok(seen)
}

/// An installation the usage blocked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked {
    pub installation: String,
    pub entity: String,
    pub reason: String,
}

/// Add `seen` to the installations' months; block every one now over its
/// quota (not lifted for that month). Serials of no installation (the
/// publisher's own sessions) are skipped. The installations blocked now.
pub fn account(store: &dyn Store, seen: &Seen, now: i64) -> Result<Vec<Blocked>, String> {
    let mut blocked = Vec::new();
    for ((serial, m), delta) in seen {
        let Some(id) = store.by_serial(serial)? else {
            continue;
        };
        let mut total = Usage::default();
        let mut written = false;
        for _ in 0..5 {
            let (mut u, rev) = store.usage(&id, m)?;
            u.add(delta);
            if store.put_usage(&id, m, &u, rev)? {
                total = u;
                written = true;
                break;
            }
        }
        if !written {
            return Err(format!("{id}'s usage of {m} kept changing"));
        }
        let mut now_blocked = None;
        modify(store, &id, |i| {
            if i.quota_lifted.as_deref() == Some(m.as_str())
                || i.blocked.as_ref().is_some_and(|b| b.month == *m)
                || *m != month(now)
            {
                return Ok(false);
            }
            let over = if total.bucket_bytes > i.quota.bucket_bytes {
                Some(format!(
                    "{} bytes read from the release bucket in {m}, over its quota of {}",
                    total.bucket_bytes, i.quota.bucket_bytes
                ))
            } else if total.layers > i.quota.layers {
                Some(format!(
                    "{} image layers fetched in {m}, over its quota of {}",
                    total.layers, i.quota.layers
                ))
            } else {
                None
            };
            let Some(reason) = over else { return Ok(false) };
            i.blocked = Some(Block {
                month: m.clone(),
                reason: reason.clone(),
                since: now,
            });
            now_blocked = Some(Blocked {
                installation: i.id.clone(),
                entity: i.entity.clone(),
                reason,
            });
            Ok(true)
        })?;
        blocked.extend(now_blocked);
    }
    Ok(blocked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Quota, Status};
    use crate::store::Memory;

    const LOG: &str = r#"{"Records":[
      {"eventTime":"2026-12-15T10:00:00Z","eventSource":"s3.amazonaws.com","eventName":"GetObject",
       "userIdentity":{"type":"AssumedRole","arn":"arn:aws:sts::1:assumed-role/government-data-installation/4abc"},
       "sourceIPAddress":"203.0.113.7","requestParameters":{"bucketName":"rel","key":"packages/core/core-1.4.0.tar.gz"},
       "additionalEventData":{"bytesTransferredOut":1000.0}},
      {"eventTime":"2026-12-15T10:00:01Z","eventSource":"s3.amazonaws.com","eventName":"GetObject",
       "userIdentity":{"type":"AssumedRole","arn":"arn:aws:sts::1:assumed-role/government-data-installation/4ABC"},
       "sourceIPAddress":"203.0.113.7","requestParameters":{"bucketName":"rel","key":"index/stable.json"},
       "additionalEventData":{"bytesTransferredOut":10.0}},
      {"eventTime":"2026-12-15T10:00:02Z","eventSource":"ecr.amazonaws.com","eventName":"BatchGetImage",
       "userIdentity":{"type":"AssumedRole","arn":"arn:aws:sts::1:assumed-role/government-data-installation/4ABC"},
       "sourceIPAddress":"203.0.113.8","requestParameters":{"repositoryName":"government-data/core/api","imageIds":[{"imageTag":"1.4.0"}]}},
      {"eventTime":"2026-12-15T10:00:03Z","eventSource":"ecr.amazonaws.com","eventName":"GetDownloadUrlForLayer",
       "userIdentity":{"type":"AssumedRole","arn":"arn:aws:sts::1:assumed-role/government-data-installation/4ABC"},
       "sourceIPAddress":"203.0.113.8","requestParameters":{}},
      {"eventTime":"2026-12-15T10:00:04Z","eventSource":"ecr.amazonaws.com","eventName":"GetDownloadUrlForLayer",
       "errorCode":"AccessDenied",
       "userIdentity":{"type":"AssumedRole","arn":"arn:aws:sts::1:assumed-role/government-data-installation/4ABC"}},
      {"eventTime":"2026-12-15T10:00:05Z","eventSource":"s3.amazonaws.com","eventName":"GetObject",
       "userIdentity":{"type":"IAMUser","arn":"arn:aws:iam::1:user/someone"},
       "requestParameters":{"bucketName":"rel","key":"packages/x"},"additionalEventData":{"bytesTransferredOut":5.0}}
    ]}"#;

    #[test]
    fn a_log_is_read_per_session_and_month() {
        let seen = read_log(LOG.as_bytes(), "government-data-installation", "rel").unwrap();
        assert_eq!(seen.len(), 1);
        let u = &seen[&("4ABC".to_string(), "2026-12".to_string())];
        assert_eq!(u.bucket_bytes, 1010);
        assert_eq!(u.bucket_objects, 2);
        assert_eq!(u.manifests, 1);
        assert_eq!(u.layers, 1, "the refused one is not counted");
        assert!(u.pulled.contains("packages/core/core-1.4.0.tar.gz"));
        assert!(u.pulled.contains("government-data/core/api:1.4.0"));
        assert_eq!(u.addresses.len(), 2);
    }

    #[test]
    fn over_the_quota_blocks_for_the_month_once() {
        let store = Memory::default();
        let mut i = crate::record::tests::sample();
        i.status = Status::Issued;
        i.quota = Quota {
            bucket_bytes: 1500,
            layers: 100,
        };
        store.create(&i).unwrap();
        store.put_serial("4abc", &i.id).unwrap();
        let seen = read_log(LOG.as_bytes(), "government-data-installation", "rel").unwrap();
        let now = 1_797_292_800 + 14 * 86_400; // 2026-12-15
        assert!(account(&store, &seen, now).unwrap().is_empty());
        let b = account(&store, &seen, now).unwrap();
        assert_eq!(b.len(), 1);
        assert!(b[0].reason.contains("2020 bytes"));
        assert!(
            account(&store, &seen, now).unwrap().is_empty(),
            "blocked once"
        );
        let (got, _) = store.get(&i.id).unwrap().unwrap();
        assert!(!got.may_download("2026-12"));
        assert_eq!(store.usage(&i.id, "2026-12").unwrap().0.bucket_bytes, 3030);
    }
}
