//! The master's part of the lake's DRBD (core decision 0109): once two
//! lake machines hold a copy of the lake's disk, the master is the
//! resource's diskless tiebreaker, so a lake machine cut off from the
//! others loses quorum and stops writing while the other, with the master,
//! takes the lake.
//!
//! Before each round the agent asks the core (`GET /updater/v1/lake/drbd`)
//! what the master's part is. The agent is sandboxed (no kernel modules, a
//! read-only system), so it does not run DRBD itself: it fetches the
//! core's tool `qd-lake-drbd` and DRBD's kit (checking each against the
//! SHA-256 the core names, the kit's files against its `SHA256SUMS`) into
//! [`DIR`] and writes there the arguments of the tool's `apply`; the unit
//! `qd-lake-tiebreaker.path`, which install.sh puts in place, runs the tool
//! as root when they change (`qd-lake-drbd from-agent DIR`). Nothing is
//! written while the core says nothing of the lake's DRBD (an older core,
//! or no lake machine on DRBD).

use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Where the agent leaves the tool, the kit and the arguments.
pub const DIR: &str = "/var/lib/government-data/lake-drbd";

/// One node of the resource, as the core says it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Node {
    pub name: String,
    pub node_id: u8,
    pub address: String,
    #[serde(default)]
    pub diskless: bool,
}

/// The master's part.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Part {
    #[serde(rename = "self")]
    pub me: String,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub leaving: bool,
}

/// A file the core serves, by its hash.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Served {
    #[serde(alias = "sums_sha256")]
    pub sha256: String,
    pub url: String,
}

/// The core's answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Answer {
    pub lake: Option<Part>,
    pub tool: Option<Served>,
    pub kit: Option<Served>,
    /// What each lake machine says of the lake's disk and of its role
    /// backups' room ([`crate::lake_room`]); none from an older core.
    #[serde(default)]
    pub disks: Vec<crate::lake_room::LakeDisk>,
    /// The move into pools and the pools ([`crate::lake_pools`]).
    #[serde(flatten)]
    pub pools: crate::lake_pools::LakePools,
    /// How an update would keep the lake now (the user's ruling of
    /// 2026-12-13); none from an older core.
    #[serde(default)]
    pub rollback_point: Option<crate::lake_room::PointAnswer>,
}

/// Fetches a path of the core's API (`/install/...`) as bytes.
pub trait Fetch {
    fn fetch(&self, path: &str) -> Result<Vec<u8>, String>;
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn field(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

/// The tool's `apply` arguments, one a line; none when a value is out of
/// form.
pub fn apply_args(part: &Part) -> Option<Vec<String>> {
    if !field(&part.me) {
        return None;
    }
    let mut args = vec![
        "--self".to_string(),
        part.me.clone(),
        "--disk".into(),
        "none".into(),
    ];
    if part.leaving {
        args.push("--leaving".into());
        return Some(args);
    }
    for n in &part.nodes {
        if !field(&n.name) || !field(&n.address) || n.node_id > 31 {
            return None;
        }
        let kind = if n.diskless { ":diskless" } else { "" };
        args.push("--node".into());
        args.push(format!("{}:{}:{}{kind}", n.name, n.node_id, n.address));
    }
    Some(args)
}

/// The path under the core's API of a URL it names (`/api/install/...`
/// → `/install/...`); none for anything else.
fn api_path(url: &str) -> Option<&str> {
    let path = url.strip_prefix("/api")?;
    path.starts_with("/install/").then_some(path)
}

/// `bytes` at `path`, written whole (a temporary file renamed), 0700 for
/// the tool, 0600 else.
fn put(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let next = path.with_extension("partial");
    std::fs::write(&next, bytes).map_err(|e| format!("{}: {e}", next.display()))?;
    std::fs::set_permissions(&next, std::fs::Permissions::from_mode(mode))
        .map_err(|e| format!("{}: {e}", next.display()))?;
    std::fs::rename(&next, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The kit's files and their hashes, from its `SHA256SUMS`.
fn kit_files(sums: &str) -> Result<Vec<(String, String)>, String> {
    sums.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let (sha, name) = line
                .split_once(char::is_whitespace)
                .ok_or_else(|| format!("the kit's SHA256SUMS line {line:?}"))?;
            let name = name.trim().trim_start_matches('*');
            let plain = !name.is_empty()
                && !name.starts_with('.')
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._+-~".contains(&b));
            if !plain || sha.len() != 64 {
                return Err(format!("the kit's SHA256SUMS names {name:?}"));
            }
            Ok((sha.to_ascii_lowercase(), name.to_string()))
        })
        .collect()
}

/// What one look did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    /// Nothing to do: the core says nothing of the lake's DRBD, or the
    /// arguments are the ones written.
    Nothing,
    /// New arguments written (the unit runs the tool).
    Written,
}

/// One look: the tool and kit kept the core's, the arguments written when
/// they changed.
pub fn look(answer: &Answer, fetch: &dyn Fetch, dir: &Path) -> Result<Done, String> {
    let Some(part) = &answer.lake else {
        return Ok(Done::Nothing);
    };
    let args = apply_args(part).ok_or("the core's lake layout has a value out of form")?;
    let file = dir.join("args");
    let text = format!("{}\n", args.join("\n"));
    let written = std::fs::read_to_string(&file).ok();
    // Leaving a resource the master never joined: nothing to fetch.
    if part.leaving && written.is_none() {
        return Ok(Done::Nothing);
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !part.leaving {
        keep_tool(answer, fetch, dir)?;
        keep_kit(answer, fetch, dir)?;
    }
    if written.as_deref() == Some(text.as_str()) {
        return Ok(Done::Nothing);
    }
    put(&file, text.as_bytes(), 0o600)?;
    Ok(Done::Written)
}

fn keep_tool(answer: &Answer, fetch: &dyn Fetch, dir: &Path) -> Result<(), String> {
    let tool = answer
        .tool
        .as_ref()
        .ok_or("the core serves no lake DRBD tool")?;
    let path = dir.join("qd-lake-drbd");
    let want = tool.sha256.to_ascii_lowercase();
    if std::fs::read(&path).is_ok_and(|b| sha256_hex(&b) == want) {
        return Ok(());
    }
    let url = api_path(&tool.url).ok_or("the tool's address is not the core's")?;
    let bytes = fetch.fetch(url)?;
    if sha256_hex(&bytes) != want {
        return Err("the core's lake DRBD tool is not the one it names".into());
    }
    put(&path, &bytes, 0o700)?;
    tracing::info!(sha256 = %want, "the lake's DRBD tool is the core's");
    Ok(())
}

fn keep_kit(answer: &Answer, fetch: &dyn Fetch, dir: &Path) -> Result<(), String> {
    let kit = answer
        .kit
        .as_ref()
        .ok_or("the core serves no lake DRBD kit")?;
    let kit_dir: PathBuf = dir.join("kit");
    let sums_path = kit_dir.join("SHA256SUMS");
    let want = kit.sha256.to_ascii_lowercase();
    if std::fs::read(&sums_path).is_ok_and(|b| sha256_hex(&b) == want) {
        return Ok(());
    }
    let base = api_path(&kit.url).ok_or("the kit's address is not the core's")?;
    let sums = fetch.fetch(&format!("{base}SHA256SUMS"))?;
    if sha256_hex(&sums) != want {
        return Err("the core's lake DRBD kit is not the one it names".into());
    }
    let text = String::from_utf8(sums.clone()).map_err(|_| "the kit's SHA256SUMS is not text")?;
    std::fs::create_dir_all(&kit_dir).map_err(|e| format!("{}: {e}", kit_dir.display()))?;
    for (sha, name) in kit_files(&text)? {
        let path = kit_dir.join(&name);
        if std::fs::read(&path).is_ok_and(|b| sha256_hex(&b) == sha) {
            continue;
        }
        let bytes = fetch.fetch(&format!("{base}{name}"))?;
        if sha256_hex(&bytes) != sha {
            return Err(format!(
                "the kit's {name} is not the one its SHA256SUMS names"
            ));
        }
        put(&path, &bytes, 0o600)?;
    }
    // SHA256SUMS last: the kit is whole once it is there.
    put(&sums_path, &sums, 0o600)?;
    tracing::info!("the lake's DRBD kit is the core's");
    Ok(())
}

#[cfg(test)]
#[path = "lake_tiebreaker_tests.rs"]
mod tests;
