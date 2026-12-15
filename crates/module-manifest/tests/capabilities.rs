//! Whether installed modules meet a module's requirements, and what a
//! removal would leave without a provider (decision 0002 step 4).

use module_manifest::{lost_on_removal, unmet, Loss, Manifest, Why};

fn module(name: &str, provides: &str, requires: &str) -> Manifest {
    Manifest::parse(&format!(
        "name: {name}\nversion: 1.0.0\nprovides: {{ capabilities: [{provides}] }}\n\
         requires: {{ capabilities: [{requires}] }}\n"
    ))
    .unwrap()
}

const LAKE: &str = "{ name: lake, version: 1, protocols: [s3, iceberg-rest, sts] }";

fn lake_rustfs() -> Manifest {
    module("lake-rustfs", LAKE, "")
}

fn government_data(requirement: &str) -> Manifest {
    module("core", "", requirement)
}

#[test]
fn a_requirement_is_met_by_name_version_and_every_protocol() {
    let qd = government_data("{ name: lake, version: 1, protocols: [s3, sts] }");
    assert!(unmet(&qd, &[lake_rustfs(), qd.clone()]).is_empty());
}

#[test]
fn a_missing_protocol_is_not_met() {
    let qd = government_data("{ name: lake, version: 1, protocols: [s3, mtls-gate] }");
    let u = unmet(&qd, &[lake_rustfs()]);
    assert_eq!(u.len(), 1);
    assert_eq!(u[0].why, Why::MissingProtocols(vec!["mtls-gate".into()]));
    assert!(!u[0].optional);
}

#[test]
fn a_missing_version_is_not_met() {
    let qd = government_data("{ name: lake, version: 2, protocols: [s3] }");
    let u = unmet(&qd, &[lake_rustfs()]);
    assert_eq!(u[0].why, Why::OtherVersions(vec![1]));
    assert_eq!((u[0].capability.as_str(), u[0].version), ("lake", 2));
    assert_eq!(unmet(&qd, &[])[0].why, Why::NoProvider);
}

#[test]
fn a_module_does_not_meet_its_own_requirement() {
    let both = module(
        "lake-rustfs",
        LAKE,
        "{ name: lake, version: 1, protocols: [s3] }",
    );
    assert_eq!(
        unmet(&both, std::slice::from_ref(&both))[0].why,
        Why::NoProvider
    );
}

#[test]
fn an_optional_requirement_that_is_missing_is_marked_optional() {
    let orch = module(
        "orchestrator",
        "",
        "{ name: sql-query, version: 1, protocols: [trino-client-protocol], optional: true }",
    );
    let u = unmet(&orch, &[lake_rustfs()]);
    assert!(u[0].optional);
    assert_eq!(u[0].why, Why::NoProvider);
}

#[test]
fn removing_the_only_provider_is_a_loss() {
    let qd = government_data("{ name: lake, version: 1, protocols: [s3] }");
    let installed = [qd, lake_rustfs()];
    assert_eq!(
        lost_on_removal("lake-rustfs", &installed),
        [Loss {
            module: "core".into(),
            capability: "lake".into(),
            version: 1,
            optional: false,
        }]
    );
    assert!(lost_on_removal("core", &installed).is_empty());
}

#[test]
fn removing_a_provider_is_allowed_while_another_provides_it() {
    let qd = government_data("{ name: lake, version: 1, protocols: [s3] }");
    let other = module("lake-other", LAKE, "");
    assert!(lost_on_removal("lake-rustfs", &[qd, lake_rustfs(), other]).is_empty());
}

#[test]
fn another_provider_without_the_protocols_used_does_not_count() {
    let qd = government_data("{ name: lake, version: 1, protocols: [s3, sts] }");
    let other = module(
        "lake-other",
        "{ name: lake, version: 1, protocols: [s3] }",
        "",
    );
    let lost = lost_on_removal("lake-rustfs", &[qd, lake_rustfs(), other]);
    assert_eq!(lost.len(), 1);
}

#[test]
fn an_optional_requirement_lost_is_marked_optional() {
    let obs = module(
        "observability",
        "",
        "{ name: lake, version: 1, protocols: [s3], optional: true }",
    );
    let lost = lost_on_removal("lake-rustfs", &[obs, lake_rustfs()]);
    assert!(lost[0].optional);
}

#[test]
fn a_requirement_not_met_before_is_not_a_loss() {
    let qd = government_data("{ name: lake, version: 2, protocols: [s3] }");
    assert!(lost_on_removal("lake-rustfs", &[qd, lake_rustfs()]).is_empty());
}

#[test]
fn a_module_states_the_cores_versions_it_runs_against() {
    let core = Manifest::parse("name: core\nversion: 1.4.0\n").unwrap();
    let with = |range: &str| {
        Manifest::parse(&format!(
            "name: quality\nversion: 1.0.0\nrequires:\n  core: \"{range}\"\n"
        ))
        .unwrap()
    };
    assert_eq!(
        module_manifest::core_unmet(&with(">=1.4.0, <2.0.0"), std::slice::from_ref(&core)),
        None
    );
    let newer = module_manifest::core_unmet(&with(">=1.5.0"), &[core]).unwrap();
    assert!(newer.contains("1.4.0 is installed"), "{newer}");
    assert!(
        module_manifest::core_unmet(&with(">=1.4.0"), &[]).is_some(),
        "no core"
    );
    let any = Manifest::parse("name: docs\nversion: 1.0.0\n").unwrap();
    assert_eq!(module_manifest::core_unmet(&any, &[]), None);
    assert!(
        Manifest::parse("name: q\nversion: 1.0.0\nrequires:\n  core: \"not a range\"\n").is_err()
    );
}

fn trino(name: &str, version: &str, provides: &str, requires: &str) -> Manifest {
    Manifest::parse(&format!(
        "name: {name}\nversion: {version}\nprovides: {{ capabilities: [{provides}] }}\n\
         requires: {{ capabilities: [{requires}] }}\n"
    ))
    .unwrap()
}

#[test]
fn a_release_whose_worker_requires_another_trino_than_its_coordinator_is_skewed() {
    let coordinator = |v: u32| {
        trino(
            "engine-trino",
            "0.1.4",
            &format!("{{ name: trino-cluster, version: {v}, protocols: [trino-internal] }}"),
            "",
        )
    };
    let worker = trino(
        "query-trino",
        "0.2.2",
        "",
        "{ name: trino-cluster, version: 484, protocols: [trino-internal] }",
    );
    assert!(module_manifest::skewed(&[coordinator(484), worker.clone()]).is_empty());
    assert_eq!(
        module_manifest::skewed(&[coordinator(483), worker.clone()]),
        [
            "query-trino 0.2.2 requires trino-cluster 484, and engine-trino 0.1.4 provides \
          trino-cluster 483"
        ]
    );
    // No provider in the release at all is not a skew; neither is an
    // optional requirement.
    assert!(module_manifest::skewed(std::slice::from_ref(&worker)).is_empty());
    let optional = trino(
        "query-trino",
        "0.2.2",
        "",
        "{ name: trino-cluster, version: 484, protocols: [trino-internal], optional: true }",
    );
    assert!(module_manifest::skewed(&[coordinator(483), optional]).is_empty());
}

/// The real manifests of engine-trino (orchestrator) and query-trino
/// (trino), when those checkouts sit beside this one: their Trino releases
/// agree.
#[test]
fn the_checked_out_trino_modules_agree_on_their_trino_release() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let read = |rel: &str| {
        std::fs::read_to_string(root.join(rel))
            .ok()
            .map(|text| Manifest::parse(&text).unwrap())
    };
    let (Some(engine), Some(query)) = (
        read("orchestrator/modules/engine-trino/module.yaml"),
        read("trino/module.yaml"),
    ) else {
        return;
    };
    let ships = engine
        .provides
        .capabilities
        .iter()
        .find(|c| c.name == "trino-cluster")
        .expect("engine-trino provides trino-cluster")
        .version;
    let needs = query
        .requires
        .capabilities
        .iter()
        .find(|c| c.name == "trino-cluster")
        .expect("query-trino requires trino-cluster");
    assert!(!needs.optional);
    assert_eq!(needs.version, ships);
    assert!(module_manifest::skewed(&[engine, query]).is_empty());
}

#[test]
fn a_release_whose_module_needs_another_core_is_named_before_an_update() {
    let core = |v: &str| Manifest::parse(&format!("name: core\nversion: {v}\n")).unwrap();
    let quality = |range: &str| {
        Manifest::parse(&format!(
            "name: quality\nversion: 0.2.0\nrequires:\n  core: \"{range}\"\n"
        ))
        .unwrap()
    };
    let check = module_manifest::core_unmet_in_release;
    // The release's own core is the one it will run with.
    assert!(check(&[core("1.5.0"), quality(">=1.5.0")], Some(&core("1.4.0"))).is_empty());
    assert_eq!(
        check(&[core("1.4.0"), quality(">=1.5.0")], None),
        ["quality 0.2.0 requires the core >=1.5.0, and the core would be 1.4.0"]
    );
    // Without a core in the release, the installed one.
    assert_eq!(check(&[quality(">=1.5.0")], Some(&core("1.4.0"))).len(), 1);
    assert!(check(&[quality(">=1.4.0")], Some(&core("1.4.0"))).is_empty());
    assert!(check(&[quality(">=1.4.0")], None)[0].contains("none is installed"));
}
