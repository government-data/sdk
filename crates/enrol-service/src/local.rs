//! `serve`: the API on a local port, for development and tests: HTTP/1.1,
//! one request per connection, the caller's address the peer's (or the
//! first `X-Forwarded-For` with `--trust-forwarded`).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;

use crate::config::Context;
use crate::handlers;

pub(crate) fn serve(ctx: &Context, listen: &str, trust_forwarded: bool) -> Result<(), String> {
    let listener = TcpListener::bind(listen).map_err(|e| format!("{listen}: {e}"))?;
    eprintln!("enrolment service on http://{listen}");
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let peer = stream
            .peer_addr()
            .map(|a| a.ip().to_string())
            .unwrap_or_default();
        let mut reader = BufReader::new(match stream.try_clone() {
            Ok(s) => s,
            Err(_) => continue,
        });
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (method, path) = (
            parts.next().unwrap_or("").to_string(),
            parts.next().unwrap_or("/").to_string(),
        );
        let (mut length, mut forwarded) = (0usize, None);
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "content-length" => length = v.trim().parse().unwrap_or(0),
                    "x-forwarded-for" => {
                        forwarded = v.split(',').next().map(|s| s.trim().to_string());
                    }
                    _ => {}
                }
            }
        }
        let mut body = vec![0u8; length.min(64 * 1024)];
        if reader.read_exact(&mut body).is_err() {
            continue;
        }
        let ip = match (trust_forwarded, forwarded) {
            (true, Some(f)) => f,
            _ => peer,
        };
        let a = handlers::request(ctx, &method, &path, &body, &ip);
        let text = a.body.to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 {} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
            a.status,
            text.len()
        );
    }
    Ok(())
}
