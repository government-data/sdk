//! `configuration:`: the part of an entity's configuration release a
//! module imports, by its one-shot service (decision 0024, point 14).

use module_manifest::Manifest;

fn manifest(configuration: &str) -> Result<Manifest, module_manifest::ManifestError> {
    Manifest::parse(&format!(
        "name: bi-superset\nversion: 0.1.0\nhealth:\n  oneshot: [superset-init]\n\
         configuration:\n{configuration}"
    ))
}

#[test]
fn a_module_declares_the_dashboards_it_imports() {
    let m = manifest(
        "  consumes: dashboards\n  service: superset-config\n  path: /run/qd-configuration\n",
    )
    .unwrap();
    let c = m.configuration.unwrap();
    assert_eq!(c.consumes, "dashboards");
    assert_eq!(c.service, "superset-config");
    assert_eq!(c.path, "/run/qd-configuration");
    let none = Manifest::parse("name: docs\nversion: 0.1.0\n").unwrap();
    assert!(none.configuration.is_none());
}

#[test]
fn only_known_parts_plain_services_and_absolute_paths() {
    for c in [
        "  consumes: secrets\n  service: superset-config\n  path: /run/c\n",
        "  consumes: dashboards\n  service: -x\n  path: /run/c\n",
        "  consumes: dashboards\n  service: superset-init\n  path: /run/c\n",
        "  consumes: dashboards\n  service: superset-config\n  path: run/c\n",
        "  consumes: dashboards\n  service: superset-config\n  path: /run/../etc\n",
        "  consumes: dashboards\n  service: superset-config\n  path: /\n",
        "  consumes: dashboards\n  service: superset-config\n",
    ] {
        assert!(manifest(c).is_err(), "{c}");
    }
}

#[test]
fn a_module_declares_the_catalog_its_server_takes() {
    let m = Manifest::parse(
        "name: quality\nversion: 1.0.0\nconfiguration:\n  consumes: catalog\n  service: server\n  path: /updater/v1/configuration\n",
    )
    .unwrap();
    let c = m.configuration.unwrap();
    assert_eq!(
        (c.consumes.as_str(), c.path.as_str()),
        (module_manifest::CATALOG, "/updater/v1/configuration")
    );
}
