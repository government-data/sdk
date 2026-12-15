//! What the service does for each kind of event: an API request, a new
//! CloudTrail log file (usage and quota), the schedule (the gate written
//! again: a month's quota blocks end).

use std::io::Read;

use aws_client::client::Bucket;
use enrolment::service::{Answer, Call, Service};
use enrolment::usage;
use rand_core::RngCore;
use serde_json::{json, Value};

use crate::config::Context;

pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

fn random(buf: &mut [u8]) {
    rand_core::OsRng.fill_bytes(buf);
}

/// One log line on standard output (CloudWatch keeps it).
pub(crate) fn log(line: &Value) {
    println!("{line}");
}

/// An API request.
pub(crate) fn request(ctx: &Context, method: &str, path: &str, body: &[u8], ip: &str) -> Answer {
    let service = Service {
        store: ctx.store.as_ref(),
        issuer: &ctx.issuer,
        mailer: ctx.mailer.as_ref(),
        gate: ctx.gate.as_ref(),
        origin: ctx.origin.clone(),
        limits: ctx.limits,
        random: &random,
    };
    let call = Call {
        now: now(),
        ip: ip.to_string(),
    };
    let answer = if body.len() > 16 * 1024 {
        Answer {
            status: 413,
            body: json!({"error": "too_large", "message": "at most 16 KiB"}),
            log: json!({"route": path, "ip": ip, "status": 413}),
        }
    } else {
        service.handle(&call, method, path, body)
    };
    log(&answer.log);
    answer
}

/// New CloudTrail log files (an S3 notification's records): each counted
/// once; installations over their quota blocked, the gate written, an alert
/// published.
pub(crate) fn log_files(ctx: &Context, event: &Value) -> Result<(), String> {
    let mut blocked = Vec::new();
    for r in event["Records"].as_array().into_iter().flatten() {
        let (Some(bucket), Some(key)) = (
            r["s3"]["bucket"]["name"].as_str(),
            r["s3"]["object"]["key"].as_str(),
        ) else {
            continue;
        };
        let key = url_decode(key);
        if !key.ends_with(".json.gz") || !ctx.store.claim_log(&key)? {
            continue;
        }
        let counted = (|| {
            let gz = Bucket::new(ctx.account.clone(), bucket)
                .get(&key)
                .map_err(|e| e.to_string())?;
            let mut json = Vec::new();
            flate2::read::GzDecoder::new(gz.as_slice())
                .read_to_end(&mut json)
                .map_err(|e| format!("{key}: not gzip: {e}"))?;
            let seen = usage::read_log(&json, &ctx.role_name, &ctx.origin.bucket)?;
            let n = seen.len();
            usage::account(ctx.store.as_ref(), &seen, now()).map(|b| (b, n))
        })();
        match counted {
            Ok((b, sessions)) => {
                if sessions > 0 {
                    log(&json!({"event": "usage", "file": key, "sessions": sessions}));
                }
                blocked.extend(b);
            }
            Err(e) => {
                ctx.store.release_log(&key)?;
                return Err(e);
            }
        }
    }
    if blocked.is_empty() {
        return Ok(());
    }
    ctx.gate.apply(ctx.store.as_ref(), now())?;
    for b in &blocked {
        log(
            &json!({"event": "blocked", "installation": b.installation, "entity": b.entity, "reason": b.reason}),
        );
        if let Some(topic) = &ctx.alerts {
            let text = format!(
                "Installation {} ({}) was blocked: {}.\n\nIts downloads are refused until the month ends (UTC). \
                 To lift it now: qsdk installations unblock {}\nTo raise its quota: qsdk installations quota {} --bucket-gb N --layers N",
                b.installation, b.entity, b.reason, b.installation, b.installation
            );
            if let Err(e) = topic.publish(
                &format!("Installation over its download quota: {}", b.entity),
                &text,
            ) {
                log(&json!({"event": "alert_failed", "error": e.to_string()}));
            }
        }
    }
    Ok(())
}

/// The schedule: the gate written from the records (a new month lifts the
/// last month's quota blocks).
pub(crate) fn reconcile(ctx: &Context) -> Result<(), String> {
    ctx.gate.apply(ctx.store.as_ref(), now())?;
    log(&json!({"event": "gate_written"}));
    Ok(())
}

/// An S3 event's key: `+` is a space, `%XX` a byte.
fn url_decode(text: &str) -> String {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::url_decode;

    #[test]
    fn keys_are_decoded() {
        assert_eq!(
            url_decode("AWSLogs/1/a%3Ab+c.json.gz"),
            "AWSLogs/1/a:b c.json.gz"
        );
    }
}
