//! `route.via: gate`: a route to a service that runs on the module's role
//! machines, reached through that machine's gate (decision 0009, amendment
//! of 2026-11-30).

use module_manifest::{gate_role, Manifest, ManifestError, Via};

fn manifest(rest: &str) -> Result<Manifest, ManifestError> {
    Manifest::parse(&format!("name: lake-x\nversion: 0.6.0\n{rest}"))
}

const ROLES: &str = "topology:\n  roles:\n    - name: lake\n      services: [store, gate]\n      \
                     strategy: all\n    - name: lake-replica\n      services: [store, gate]\n      \
                     strategy: all\n";

#[test]
fn a_route_via_the_gate_reaches_the_first_role_that_runs_its_service() {
    let m = manifest(&format!(
        "route: {{ path: /console, service: gate, port: 443, via: gate }}\n{ROLES}"
    ))
    .unwrap();
    let route = m.route.clone().unwrap();
    assert_eq!(route.via, Some(Via::Gate));
    assert!(route.via_gate());
    let role = gate_role(&route, m.topology.as_ref()).unwrap();
    assert_eq!(role.name, "lake");
    assert_eq!(
        m.agent_needed().unwrap().to_string(),
        module_manifest::ROUTE_VIA_AGENT
    );
}

#[test]
fn without_via_the_route_is_on_the_master_as_before() {
    let m = manifest("route: { path: /docs, service: web, port: 8080 }\n").unwrap();
    let route = m.route.clone().unwrap();
    assert_eq!(route.via, None);
    assert!(!route.via_gate());
    assert_eq!(m.agent_needed(), None);
}

#[test]
fn via_gate_needs_a_role_that_runs_the_service() {
    for rest in [
        "route: { path: /console, service: gate, port: 443, via: gate }\n".to_string(),
        format!("route: {{ path: /console, service: web, port: 443, via: gate }}\n{ROLES}"),
    ] {
        match manifest(&rest) {
            Err(ManifestError::Invalid(why)) => assert!(why.contains("route.via"), "{why}"),
            other => panic!("{rest}: expected Invalid, got {other:?}"),
        }
    }
}

#[test]
fn via_is_gate_or_nothing() {
    let rest =
        format!("route: {{ path: /console, service: gate, port: 443, via: tunnel }}\n{ROLES}");
    assert!(manifest(&rest).is_err());
}

#[test]
fn s3_is_off_unless_the_route_says_so() {
    let on = manifest(&format!(
        "route: {{ path: /console, service: gate, port: 443, via: gate, s3: true }}\n{ROLES}"
    ))
    .unwrap();
    assert!(on.route.unwrap().s3);
    let off = manifest("route: { path: /docs, service: web, port: 8080 }\n").unwrap();
    assert!(!off.route.unwrap().s3);
}
