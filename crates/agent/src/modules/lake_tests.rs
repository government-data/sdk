//! A module of the master that requires the lake (decision 0019, point 4
//! and Open 1): its `add` waits for the lake's values, issues its stores'
//! keys once, sends them, and writes the buckets into its `.env`.

use std::collections::BTreeMap;

use super::fake_provision::FakeProvision;
use super::tests::Fake;
use super::*;

const OBSERVABILITY: &str = "requires: { capabilities: [{ name: lake, version: 1, \
    protocols: [s3], stores: [logs, metrics] }] }\nsecrets: { uid: 10001 }\n";
const LAKE: &str = "provides: { capabilities: [{ name: lake, version: 1, protocols: [s3] }] }\n";

fn fake(features: &[&str]) -> Fake {
    let mut f = Fake::new(&[("quality-data", ""), ("lake-rustfs", LAKE)])
        .with_index("observability", OBSERVABILITY);
    f.provision = FakeProvision::with_features(features);
    f
}

fn lake_values() -> BTreeMap<String, String> {
    [
        ("QD_LAKE_NAME", "lake-1"),
        ("QD_LAKE_GATE", "lake-1:443"),
        ("QD_LAKE_WAREHOUSE", "qd-lake"),
    ]
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .into()
}

fn env(f: &Fake) -> BTreeMap<String, String> {
    f.provision.env.borrow()["observability"]
        .iter()
        .cloned()
        .collect()
}

#[test]
fn add_waits_for_the_lake_and_is_refused_without_one() {
    let f = fake(&["lake-values", "lake-stores"]);
    let refused = add(&f, "observability").unwrap_err();
    // It says what to do: join and approve a lake machine, run it again.
    assert!(
        refused.contains("no lake machine is approved yet")
            && refused.contains("join a lake machine in Settings → Execution, approve it")
            && refused.contains("run the command again"),
        "{refused}"
    );
    assert!(
        f.provision.stores_sent.borrow().is_empty(),
        "nothing sent before"
    );
}

#[test]
fn with_the_lake_add_makes_the_stores_and_writes_them() {
    let f = fake(&["lake-values", "lake-stores"]);
    *f.provision.lake.borrow_mut() = Some(lake_values());
    add(&f, "observability").unwrap();
    let env = env(&f);
    assert_eq!(env["QD_LAKE_GATE"], "lake-1:443");
    assert_eq!(env["QD_LAKE_STORE_LOGS"], "qd-store-observability-logs");
    assert_eq!(
        env["QD_LAKE_STORE_METRICS"],
        "qd-store-observability-metrics"
    );
    let sent = f.provision.stores_sent.borrow().clone();
    let first = sent.last().unwrap().clone();
    let access = f
        .provision
        .secret_of("observability", "lake-store-logs-access-key")
        .unwrap();
    assert_eq!(first["logs"].0, access, "the issued file's keys");
    assert_ne!(first["logs"].0, first["metrics"].0);

    let m = module_manifest::Manifest::parse(&format!(
        "name: observability\nversion: 0.1.0\n{OBSERVABILITY}"
    ))
    .unwrap();
    lake::lake_env(&f.provision, &m).unwrap();
    let again = f.provision.stores_sent.borrow().last().unwrap().clone();
    assert_eq!(again, first, "the same keys sent again");
}

#[test]
fn an_older_core_without_the_lake_s_values_leaves_them_to_the_person() {
    let f = fake(&[]);
    let m = module_manifest::Manifest::parse(
        "name: engine\nversion: 0.1.0\nrequires: { capabilities: [{ name: lake, version: 1, protocols: [s3] }] }\n",
    )
    .unwrap();
    assert_eq!(lake::lake_env(&f.provision, &m).unwrap(), Vec::new());
    assert!(!f.provision.notes().contains(&"lake_values".to_string()));
}

#[test]
fn a_store_the_lake_did_not_make_fails_add() {
    let f = fake(&["lake-values", "lake-stores"]);
    *f.provision.lake.borrow_mut() = Some(lake_values());
    *f.provision.store_fails.borrow_mut() = Some("metrics".into());
    let refused = add(&f, "observability").unwrap_err();
    assert!(
        refused.contains("did not make the store metrics"),
        "{refused}"
    );
}

#[test]
fn an_older_core_refuses_the_lake_s_values_and_stores_before_anything() {
    let f = fake(&["lake-values"]);
    *f.provision.lake.borrow_mut() = Some(lake_values());
    let refused = add(&f, "observability").unwrap_err();
    assert!(refused.contains("lake-stores"), "{refused}");
    assert!(f.provision.stores_sent.borrow().is_empty());
}

#[test]
fn a_store_s_env_key_is_its_name_in_capitals() {
    assert_eq!(lake::store_key("logs"), "QD_LAKE_STORE_LOGS");
    assert_eq!(lake::store_key("long-term"), "QD_LAKE_STORE_LONG_TERM");
}
