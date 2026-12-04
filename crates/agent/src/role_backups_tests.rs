use std::cell::RefCell;

use updater::engine::ReplicaState;

use super::*;

const LAKE: &str = "name: lake-rustfs\nversion: 0.7.0\ndata:\n  volumes:\n    \
    - { name: rustfs-data, service: rustfs, path: /data, backup: replica }\n    \
    - { name: admin-state, service: admin-local, path: /state }\n\
    topology:\n  roles:\n    - { name: lake, services: [rustfs, gate], strategy: all }\n    \
    - { name: lake-replica, services: [rustfs, gate], strategy: all }\n";

fn no_replica() -> Vec<Replica> {
    vec![Replica {
        module: "lake-rustfs".into(),
        volume: "rustfs-data".into(),
        state: ReplicaState::NoReplica,
    }]
}

fn answer(state: &str) -> RoleBackupAnswer {
    let machines = match state {
        "checked" => vec![MachineDump {
            name: "lake-1".into(),
            state: "checked".into(),
            volumes: vec![DumpedVolume {
                volume: "rustfs-data".into(),
                bytes: 4096,
                sha256: "a".repeat(64),
            }],
            error: None,
        }],
        "failed" => vec![MachineDump {
            name: "lake-1".into(),
            state: "failed".into(),
            volumes: Vec::new(),
            error: Some("not enough free space".into()),
        }],
        _ => Vec::new(),
    };
    RoleBackupAnswer {
        state: state.into(),
        machines,
        error: None,
    }
}

#[test]
fn a_replicated_volume_with_no_replica_is_asked_of_each_role_that_runs_it() {
    let m = Manifest::parse(LAKE).unwrap();
    let volumes = volumes_of(&m, &no_replica());
    let roles: Vec<&str> = volumes.iter().map(|v| v.role.as_str()).collect();
    assert_eq!(roles, ["lake", "lake-replica"]);
    assert!(volumes
        .iter()
        .all(|v| v.volume == "rustfs-data" && v.path == "/data"));
    assert!(volumes_of(&m, &[]).is_empty(), "a replica in sync: none");
}

#[test]
fn checked_lists_each_machine_s_dump_and_asks_under_the_id() {
    let m = Manifest::parse(LAKE).unwrap();
    let asked = vec![("lake-rustfs".to_string(), volumes_of(&m, &no_replica()))];
    let requests = RefCell::new(Vec::new());
    let request = |module: &str, v: &[RoleVolume]| {
        requests.borrow_mut().push((module.to_string(), v.len()));
        Ok(())
    };
    let (state, pieces) = collect(&asked, "b1", true, request, |_| Ok(answer("checked"))).unwrap();
    assert_eq!(state, RoleBackup::Checked);
    assert_eq!(requests.into_inner(), [("lake-rustfs".to_string(), 2)]);
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].machine, "lake-1");
    assert_eq!(pieces[0].id, "b1");
    assert_eq!(pieces[0].bytes, 4096);
}

#[test]
fn pending_failed_and_a_core_without_the_feature() {
    let asked = vec![("lake-rustfs".to_string(), Vec::new())];
    let ok = |_: &str, _: &[RoleVolume]| Ok(());
    let (state, pieces) = collect(&asked, "b1", true, ok, |_| Ok(answer("pending"))).unwrap();
    assert_eq!(state, RoleBackup::Pending);
    assert!(pieces.is_empty());
    let (state, _) = collect(&asked, "b1", true, ok, |_| Ok(answer("failed"))).unwrap();
    assert_eq!(
        state,
        RoleBackup::Failed("lake-rustfs on lake-1: not enough free space".into())
    );
    let never = |_: &str| -> Result<RoleBackupAnswer, String> { panic!("not asked") };
    let (state, _) = collect(&asked, "b1", false, ok, never).unwrap();
    assert!(matches!(state, RoleBackup::Failed(why) if why.contains("does not back up")));
    let down = |_: &str, _: &[RoleVolume]| Err("core does not answer".to_string());
    assert!(collect(&asked, "b1", true, down, |_| Ok(answer("checked"))).is_err());
}
