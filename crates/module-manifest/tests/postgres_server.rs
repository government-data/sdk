//! `data.postgres` (sdk decision 0030): the PostgreSQL server a module runs,
//! with its major, so the agent upgrades the data when a release changes it.

use module_manifest::{Manifest, ManifestError, PostgresServer};

fn with(postgres: &str) -> Result<Manifest, ManifestError> {
    Manifest::parse(&format!(
        "name: core\nversion: 1.4.0\ndata:\n  postgres:\n{postgres}"
    ))
}

#[test]
fn the_server_names_its_service_major_and_volume() {
    let m = with("    service: postgres\n    major: 16\n    volume: pgdata\n").unwrap();
    let pg = m.data.postgres.as_ref().unwrap();
    assert_eq!(pg.service, "postgres");
    assert_eq!(pg.major, 16);
    assert_eq!(pg.volume, "pgdata");
    assert_eq!(pg.path, "/var/lib/postgresql/data");
    assert_eq!(pg.image_name(), "postgres");
    assert_eq!(PostgresServer::VOLUME_VARIABLE, "QD_POSTGRES_VOLUME");
    // Kept among the critical pieces' description.
    assert!(m.data.critical().postgres.is_some());
}

#[test]
fn an_image_and_a_path_of_its_own() {
    let m = with(concat!(
        "    service: db\n    major: 18\n    volume: pgdata\n",
        "    image: postgres-18\n    path: /var/lib/postgresql\n"
    ))
    .unwrap();
    let pg = m.data.postgres.unwrap();
    assert_eq!(pg.image_name(), "postgres-18");
    assert_eq!(pg.path, "/var/lib/postgresql");
}

#[test]
fn a_manifest_without_it_runs_no_server() {
    let m = Manifest::parse("name: quality\nversion: 0.1.0\n").unwrap();
    assert!(m.data.postgres.is_none());
}

#[test]
fn what_cannot_be_a_server_is_refused() {
    for (bad, says) in [
        (
            "    service: postgres\n    major: 9\n    volume: pgdata\n",
            "major 9",
        ),
        (
            "    service: postgres\n    major: 100\n    volume: pgdata\n",
            "major 100",
        ),
        (
            "    service: postgres\n    major: 16\n    volume: Pg Data\n",
            "data.postgres",
        ),
        (
            "    service: '-x'\n    major: 16\n    volume: pgdata\n",
            "not a Compose service",
        ),
        (
            "    service: postgres\n    major: 16\n    volume: pgdata\n    path: data\n",
            "not an absolute path",
        ),
    ] {
        match with(bad) {
            Err(ManifestError::Invalid(why)) => assert!(why.contains(says), "{why}"),
            other => panic!("{bad}: expected Invalid, got {other:?}"),
        }
    }
}
