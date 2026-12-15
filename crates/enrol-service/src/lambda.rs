//! The Lambda runtime API loop (provided.al2023), by hand: ask for the next
//! event, answer it. One event at a time.

use serde_json::{json, Value};

use crate::config::Context;
use crate::handlers;

/// Serve events until the runtime stops the process.
pub(crate) fn run(ctx: &Context, api: &str) -> Result<(), String> {
    let base = format!("http://{api}/2018-06-01/runtime/invocation");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    loop {
        let mut next = agent
            .get(&format!("{base}/next"))
            .call()
            .map_err(|e| format!("runtime API: {e}"))?;
        let id = next
            .headers()
            .get("lambda-runtime-aws-request-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let text = next.body_mut().read_to_string().unwrap_or_default();
        let event: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        match handle(ctx, &event) {
            Ok(answer) => {
                let _ = agent
                    .post(&format!("{base}/{id}/response"))
                    .send(answer.to_string());
            }
            Err(e) => {
                handlers::log(&json!({"event": "error", "error": e}));
                let _ = agent
                    .post(&format!("{base}/{id}/error"))
                    .send(json!({"errorMessage": e, "errorType": "Failed"}).to_string());
            }
        }
    }
}

/// One event: an HTTP API (payload 2.0) request, S3 notifications of new
/// log files, or the schedule.
pub(crate) fn handle(ctx: &Context, event: &Value) -> Result<Value, String> {
    if let Some(http) = event["requestContext"].get("http") {
        let method = http["method"].as_str().unwrap_or("GET");
        let path = event["rawPath"].as_str().unwrap_or("/");
        let ip = http["sourceIp"].as_str().unwrap_or_default();
        let body = match (event["body"].as_str(), event["isBase64Encoded"].as_bool()) {
            (Some(b), Some(true)) => base64_decode(b),
            (Some(b), _) => b.as_bytes().to_vec(),
            (None, _) => Vec::new(),
        };
        let a = handlers::request(ctx, method, path, &body, ip);
        return Ok(json!({
            "statusCode": a.status,
            "headers": {"content-type": "application/json", "cache-control": "no-store"},
            "body": a.body.to_string(),
        }));
    }
    if event["Records"].is_array() {
        handlers::log_files(ctx, event)?;
        return Ok(json!({}));
    }
    if event["source"] == "aws.events"
        || event["source"] == "aws.scheduler"
        || event["reconcile"] == true
    {
        handlers::reconcile(ctx)?;
        return Ok(json!({}));
    }
    Err("an event of no known kind".into())
}

fn base64_decode(text: &str) -> Vec<u8> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let Some(v) = T.iter().position(|t| *t == c) else {
            continue;
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_bodies_are_read() {
        assert_eq!(super::base64_decode("eyJhIjoxfQ=="), br#"{"a":1}"#);
    }
}
