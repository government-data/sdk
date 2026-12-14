use std::collections::BTreeMap;
use std::sync::Mutex;

use serde_json::json;

use super::*;

/// The core's install routes, from memory, keeping what was asked.
struct Core {
    files: BTreeMap<String, Vec<u8>>,
    asked: Mutex<Vec<String>>,
}

impl Fetch for Core {
    fn fetch(&self, path: &str) -> Result<Vec<u8>, String> {
        self.asked.lock().unwrap().push(path.to_string());
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| format!("{path}: 404"))
    }
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("agent-tiebreaker-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn fake() -> (Core, Answer) {
    let tool = b"#!/bin/bash\n".to_vec();
    let deb = b"a deb".to_vec();
    let sums = format!("{}  drbd-utils_1_amd64.deb\n", sha256_hex(&deb)).into_bytes();
    let answer: Answer = serde_json::from_value(json!({
        "lake": {"self": "qd-master", "leaving": false, "nodes": [
            {"name": "lake-1", "node_id": 0, "address": "10.0.0.11", "diskless": false},
            {"name": "lake-2", "node_id": 1, "address": "10.0.0.12", "diskless": false},
            {"name": "qd-master", "node_id": 31, "address": "10.0.0.10", "diskless": true}
        ]},
        "tool": {"sha256": sha256_hex(&tool), "url": "/api/install/lake-drbd"},
        "kit": {"sums_sha256": sha256_hex(&sums), "url": "/api/install/lake-kit/"}
    }))
    .unwrap();
    let files = BTreeMap::from([
        ("/install/lake-drbd".to_string(), tool),
        ("/install/lake-kit/SHA256SUMS".to_string(), sums),
        ("/install/lake-kit/drbd-utils_1_amd64.deb".to_string(), deb),
    ]);
    (
        Core {
            files,
            asked: Mutex::new(Vec::new()),
        },
        answer,
    )
}

#[test]
fn the_master_fetches_the_tool_and_kit_once_and_writes_its_arguments() {
    let d = dir("join");
    let (core, answer) = fake();
    assert_eq!(look(&answer, &core, &d), Ok(Done::Written));
    let args = std::fs::read_to_string(d.join("args")).unwrap();
    assert_eq!(
        args,
        "--self\nqd-master\n--disk\nnone\n--node\nlake-1:0:10.0.0.11\n--node\nlake-2:1:10.0.0.12\n--node\nqd-master:31:10.0.0.10:diskless\n"
    );
    assert!(d.join("kit/drbd-utils_1_amd64.deb").exists());
    assert_eq!(core.asked.lock().unwrap().len(), 3);
    // Again: nothing fetched, nothing written.
    assert_eq!(look(&answer, &core, &d), Ok(Done::Nothing));
    assert_eq!(core.asked.lock().unwrap().len(), 3);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_file_that_is_not_the_one_named_is_refused() {
    let d = dir("refused");
    let (mut core, answer) = fake();
    core.files
        .insert("/install/lake-drbd".into(), b"something else".to_vec());
    assert!(look(&answer, &core, &d).unwrap_err().contains("tool"));
    assert!(!d.join("args").exists());
    let (mut core, answer) = fake();
    core.files.insert(
        "/install/lake-kit/drbd-utils_1_amd64.deb".into(),
        b"other".to_vec(),
    );
    assert!(look(&answer, &core, &d).unwrap_err().contains("drbd-utils"));
    assert!(!d.join("kit/SHA256SUMS").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn leaving_is_written_only_after_joining_and_nothing_without_a_lake() {
    let d = dir("leave");
    let (core, mut answer) = fake();
    answer.lake.as_mut().unwrap().leaving = true;
    assert_eq!(look(&answer, &core, &d), Ok(Done::Nothing));
    assert!(!d.join("args").exists());
    let (core, joined) = fake();
    look(&joined, &core, &d).unwrap();
    assert_eq!(look(&answer, &core, &d), Ok(Done::Written));
    assert_eq!(
        std::fs::read_to_string(d.join("args")).unwrap(),
        "--self\nqd-master\n--disk\nnone\n--leaving\n"
    );
    let none = Answer {
        lake: None,
        tool: None,
        kit: None,
        disks: Vec::new(),
        pools: Default::default(),
        rollback_point: None,
    };
    assert_eq!(look(&none, &core, &d), Ok(Done::Nothing));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_value_out_of_form_writes_nothing() {
    let part = Part {
        me: "qd master".into(),
        nodes: vec![],
        leaving: false,
    };
    assert!(apply_args(&part).is_none());
    assert_eq!(
        api_path("/api/install/lake-drbd"),
        Some("/install/lake-drbd")
    );
    assert_eq!(api_path("https://elsewhere/x"), None);
    assert_eq!(api_path("/api/../etc"), None);
}
