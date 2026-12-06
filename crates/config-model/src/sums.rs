//! `SHA256SUMS`, as `sha256sum` writes it: one line per file, the SHA-256
//! in lowercase hex, two spaces (or a space and `*`), the file's name.

use crate::Refusal;

/// The lines of `text`, `(name, sha256)`.
pub fn parse(text: &str) -> Result<Vec<(String, String)>, Refusal> {
    let mut sums = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let bad = || Refusal::Sums(format!("line {} is not `<sha256>  <name>`", i + 1));
        let (hash, rest) = line.split_once(' ').ok_or_else(bad)?;
        let name = rest
            .strip_prefix(' ')
            .or_else(|| rest.strip_prefix('*'))
            .ok_or_else(bad)?;
        if !is_sha256(hash) || name.is_empty() || name.contains('/') {
            return Err(bad());
        }
        sums.push((name.to_string(), hash.to_ascii_lowercase()));
    }
    Ok(sums)
}

/// The SHA-256 `text` gives for `name`.
pub fn sum_for(text: &str, name: &str) -> Result<String, Refusal> {
    parse(text)?
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, h)| h)
        .ok_or_else(|| Refusal::Sums(format!("no line for {name}")))
}

/// The line of `SHA256SUMS` for `name`.
pub fn line(name: &str, sha256: &str) -> String {
    format!("{sha256}  {name}\n")
}

/// Whether `text` is a SHA-256 in hex.
pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// The archive's SHA-256 `got` against the one given, `want`.
pub fn check(want: &str, got: &str) -> Result<(), Refusal> {
    if !is_sha256(want) || !want.eq_ignore_ascii_case(got) {
        return Err(Refusal::Checksum {
            want: want.to_string(),
            got: got.to_string(),
        });
    }
    Ok(())
}
