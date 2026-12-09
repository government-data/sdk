//! What a failed update says about the cause (gap 8 of the update tests,
//! 2026-12-09): the failing containers' last lines, bounded and with what
//! looks like a credential or personal data masked, and Docker Compose's
//! error without its progress lines.
//!
//! The redaction is by pattern, not by knowing every service's secrets:
//! a value after a sensitive word (`password=`, `token:`, `secret`…), a
//! URL's password, a bearer or basic credential, a JWT, a private key's
//! lines and e-mail addresses are masked. A service that logs a secret in
//! another shape would still show it: the lines go to the update's outcome
//! (the core's Updates page, `qd status`) and to the agent's journal,
//! which only administrators read.

/// Milliseconds since `t`, for a log line's `duration_ms`.
pub fn millis(t: std::time::Instant) -> u64 {
    u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// What a masked value is replaced by.
pub const REDACTED: &str = "[redacted]";

/// How many of a container's last lines are read.
pub const TAIL_LINES: usize = 50;

/// The most bytes of one container's lines kept (its last lines).
pub const TAIL_BYTES: usize = 2048;

/// The words that mark the value after them (`=` or `:`) as sensitive.
const SENSITIVE: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "authorization",
    "cookie",
    "api_key",
    "apikey",
    "api-key",
    "private_key",
    "credential",
    "access_key",
];

/// `text` with what looks like a credential or an e-mail address masked,
/// line by line; a line of a private key is dropped whole.
pub fn redact(text: &str) -> String {
    text.lines().map(redact_line).collect::<Vec<_>>().join("\n")
}

fn redact_line(line: &str) -> String {
    if line.contains("PRIVATE KEY") {
        return REDACTED.to_string();
    }
    let line = url_passwords(line);
    let line = after_keys(&line);
    words(&line)
}

/// `scheme://user:password@host` → `scheme://user:[redacted]@host`.
fn url_passwords(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c.is_whitespace() || c == '/' || c == '"' || c == '\'')
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(a) => {
                let userinfo = &authority[..a];
                match userinfo.split_once(':') {
                    Some((user, _)) => {
                        out.push_str(user);
                        out.push(':');
                        out.push_str(REDACTED);
                        out.push_str(&authority[a..]);
                    }
                    None => out.push_str(authority),
                }
            }
            None => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// A sensitive word, maybe more of its name (`password_hash`,
/// `tokenUrl`), quotes, then `=` or `:`: the value after it masked.
fn after_keys(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let bytes = line.as_bytes();
    let mut masks: Vec<(usize, usize)> = Vec::new();
    for word in SENSITIVE {
        let mut from = 0;
        while let Some(found) = lower[from..].find(word) {
            let start = from + found;
            from = start + word.len();
            let mut i = from;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || b"_.-".contains(&bytes[i]))
            {
                i += 1;
            }
            while i < bytes.len() && b"\"' ".contains(&bytes[i]) {
                i += 1;
            }
            if i >= bytes.len() || !b"=:".contains(&bytes[i]) {
                continue;
            }
            i += 1;
            while i < bytes.len() && b"\"' ".contains(&bytes[i]) {
                i += 1;
            }
            let value = i;
            while i < bytes.len() && !b" \t\"',;&}]".contains(&bytes[i]) {
                i += 1;
            }
            let scheme = &lower[value..i];
            if scheme == "bearer" || scheme == "basic" {
                while i < bytes.len() && bytes[i] == b' ' {
                    i += 1;
                }
                while i < bytes.len() && !b" \t\"',;&}]".contains(&bytes[i]) {
                    i += 1;
                }
            }
            if i > value && !line[value..i].starts_with(REDACTED) {
                masks.push((value, i));
            }
        }
    }
    masks.sort_unstable();
    let mut out = String::with_capacity(line.len());
    let mut at = 0;
    for (start, end) in masks {
        if start < at {
            continue;
        }
        out.push_str(&line[at..start]);
        out.push_str(REDACTED);
        at = end;
    }
    out.push_str(&line[at..]);
    out
}

/// Word by word: the word after `Bearer` or `Basic`, a JWT and an e-mail
/// address.
fn words(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut mask_next = false;
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String, mask_next: &mut bool| {
        if word.is_empty() {
            return;
        }
        let trimmed = word.trim_matches(|c: char| !c.is_alphanumeric());
        let lower = trimmed.to_ascii_lowercase();
        if *mask_next && !trimmed.is_empty() && trimmed != REDACTED.trim_matches(['[', ']']) {
            out.push_str(REDACTED);
            *mask_next = false;
        } else if looks_like_jwt(trimmed) {
            out.push_str(REDACTED);
        } else if looks_like_email(trimmed) {
            out.push_str("[e-mail]");
        } else {
            out.push_str(word);
        }
        if lower == "bearer" || lower == "basic" {
            *mask_next = true;
        }
        word.clear();
    };
    for c in line.chars() {
        if c.is_whitespace() {
            flush(&mut word, &mut out, &mut mask_next);
            out.push(c);
        } else {
            word.push(c);
        }
    }
    flush(&mut word, &mut out, &mut mask_next);
    out
}

fn looks_like_jwt(w: &str) -> bool {
    w.starts_with("eyJ") && w.len() >= 20 && w.matches('.').count() >= 1
}

fn looks_like_email(w: &str) -> bool {
    let Some((user, domain)) = w.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && user
            .chars()
            .all(|c| c.is_alphanumeric() || "._%+-".contains(c))
        && domain
            .chars()
            .all(|c| c.is_alphanumeric() || ".-".contains(c))
}

/// The last whole lines of `text` that fit in `max` bytes (a single line
/// longer than that is cut from its front); empty lines left out.
pub fn last_lines(text: &str, max: usize) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut size = 0;
    for line in text.lines().rev().filter(|l| !l.trim().is_empty()) {
        let add = line.len() + usize::from(!kept.is_empty());
        if size + add > max {
            if kept.is_empty() {
                let mut start = line.len().saturating_sub(max.saturating_sub(1));
                while !line.is_char_boundary(start) {
                    start += 1;
                }
                return format!("…{}", &line[start..]);
            }
            break;
        }
        size += add;
        kept.push(line);
    }
    kept.reverse();
    kept.join("\n")
}

/// Docker Compose's progress lines (` Container x  Started`, `Network y
/// Created`…), which say nothing about why it failed.
pub fn is_progress(line: &str) -> bool {
    let mut words = line.split_whitespace();
    let (Some(kind), Some(_name), Some(state)) = (words.next(), words.next(), words.next()) else {
        return false;
    };
    let kinds = ["Container", "Network", "Volume", "Image"];
    let states = [
        "Creating",
        "Created",
        "Starting",
        "Started",
        "Waiting",
        "Healthy",
        "Recreate",
        "Recreated",
        "Stopping",
        "Stopped",
        "Removing",
        "Removed",
        "Running",
        "Pulling",
        "Pulled",
        "Restarting",
        "Exited",
    ];
    kinds.contains(&kind) && states.contains(&state) && words.next().is_none()
}

/// What a failed command said, without Compose's progress lines: its last
/// lines within `max` bytes.
pub fn said(stderr: &str, max: usize) -> String {
    let kept: Vec<&str> = stderr
        .lines()
        .filter(|l| !l.trim().is_empty() && !is_progress(l))
        .collect();
    last_lines(&kept.join("\n"), max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_and_addresses_are_masked() {
        let r = redact(
            "connecting to postgres://core:s3cr3t@postgres:5432/core\n\
             PASSWORD=hunter2 other=1\n\
             {\"client_secret\": \"abc\", \"user\": \"x\"}\n\
             Authorization: Bearer abc.def\n\
             token eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.x sent\n\
             mail to maria.perez@example.com failed\n\
             -----BEGIN PRIVATE KEY-----",
        );
        assert!(!r.contains("s3cr3t"), "{r}");
        assert!(
            r.contains("postgres://core:[redacted]@postgres:5432/core"),
            "{r}"
        );
        assert!(r.contains("PASSWORD=[redacted] other=1"), "{r}");
        assert!(r.contains("\"client_secret\": \"[redacted]\""), "{r}");
        assert!(!r.contains("abc.def"), "{r}");
        assert!(!r.contains("eyJhbGci"), "{r}");
        assert!(r.contains("mail to [e-mail] failed"), "{r}");
        assert!(!r.contains("BEGIN"), "{r}");
    }

    #[test]
    fn ordinary_lines_are_kept() {
        let line = "FATAL:  database files are incompatible with server\n\
                    DETAIL:  The data directory was initialized by PostgreSQL version 16, \
                    which is not compatible with this version 17.2.\n\
                    password authentication failed for user \"quality\"";
        assert_eq!(redact(line), line);
    }

    #[test]
    fn the_last_lines_fit() {
        let text = "one\n\ntwo\nthree\n";
        assert_eq!(last_lines(text, 100), "one\ntwo\nthree");
        assert_eq!(last_lines(text, 9), "two\nthree");
        assert_eq!(last_lines("abcdefghij", 5), "…ghij");
    }

    #[test]
    fn compose_progress_is_left_out() {
        let stderr = " Container core-traefik-1  Recreated \n Container core-api-1  Started\n\
                      container core-postgres-1 exited (1)\n";
        assert_eq!(said(stderr, 600), "container core-postgres-1 exited (1)");
        assert!(!is_progress(
            "dependency failed to start: container x is unhealthy"
        ));
    }
}
