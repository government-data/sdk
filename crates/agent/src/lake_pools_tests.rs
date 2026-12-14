use super::*;

fn disk(used: u64, size: u64) -> LakeDisk {
    serde_json::from_value(serde_json::json!({
        "machine": "lake-1", "mounted": true, "fs_bytes": size, "fs_free_bytes": size - used,
    }))
    .unwrap()
}

fn answer(v: serde_json::Value) -> LakePools {
    serde_json::from_value(v).unwrap()
}

#[test]
fn the_move_is_advised_past_the_size() {
    let none = answer(serde_json::json!({ "move": null, "move_advise_bytes": 1000 }));
    let under = none.doctor(&[disk(400, 2000)], 80);
    assert_eq!(under[0].outcome, Outcome::Pass);
    let over = none.doctor(&[disk(1500, 2000)], 80);
    assert_eq!(over[0].outcome, Outcome::Warn);
    assert!(
        over[0].detail.contains("Move into a pool"),
        "{}",
        over[0].detail
    );
    assert!(!none.writes_paused());
    // An older core: nothing.
    assert!(LakePools::default()
        .doctor(&[disk(1500, 2000)], 80)
        .is_empty());
}

#[test]
fn a_move_or_a_pool_leaving_pauses_the_copies() {
    let frozen = answer(serde_json::json!({
        "move": { "state": "frozen", "pool": "pool-1", "writes_paused": true },
        "move_advise_bytes": 1000,
    }));
    assert!(frozen.writes_paused());
    assert_eq!(frozen.doctor(&[], 80)[0].outcome, Outcome::Warn);
    let leaving = answer(serde_json::json!({
        "move": { "state": "done", "pool": "pool-1", "writes_paused": true },
        "leaving": { "pool": "pool-2", "state": "kept", "error": "no connection" },
    }));
    assert!(leaving.writes_paused());
    let said = leaving.doctor(&[], 80);
    assert_eq!(said[0].outcome, Outcome::Pass);
    assert!(said[1].detail.contains("no connection"));
}

#[test]
fn each_pool_s_space_is_read_once_moved() {
    let moved = answer(serde_json::json!({
        "move": { "state": "done", "pool": "pool-1" },
        "pools": [
            { "name": "pool-1", "phase": "formed", "used_bytes": 85, "total_bytes": 100 },
            { "name": "pool-2", "phase": "formed", "used_bytes": 10, "total_bytes": 100 },
        ],
    }));
    let said = moved.doctor(&[], 80);
    let pools = said.iter().find(|f| f.check == "lake pools").unwrap();
    assert_eq!(pools.outcome, Outcome::Warn);
    assert!(pools.detail.starts_with("pool-1 85 %"), "{}", pools.detail);
    let calm = moved.doctor(&[], 90);
    let pools = calm.iter().find(|f| f.check == "lake pools").unwrap();
    assert_eq!(pools.outcome, Outcome::Pass);
}
