//! Which files a release may carry, and the secret checks.

use config_model::paths::{check_size, classify, Kind, MAX_FILE};
use config_model::{secrets, Refusal};

fn refused(path: &str) -> String {
    match classify(path) {
        Err(Refusal::NotAllowed { why, .. }) => why,
        other => panic!("{path}: expected NotAllowed, got {other:?}"),
    }
}

#[test]
fn the_catalog_and_the_dashboards_are_allowed() {
    assert_eq!(
        classify("catalog/datasets/people.yaml").unwrap(),
        Kind::Mapping {
            dataset: "people".into()
        }
    );
    assert_eq!(
        classify("catalog/rules/people/Email.yaml").unwrap(),
        Kind::Rules {
            dataset: "people".into(),
            file: "Email.yaml".into()
        }
    );
    for p in [
        "dashboards/metadata.yaml",
        "dashboards/dashboards/a.yaml",
        "dashboards/charts/a_1.yaml",
        "dashboards/datasets/a.yaml",
    ] {
        assert_eq!(classify(p).unwrap(), Kind::Dashboards, "{p}");
    }
    assert_eq!(classify("configuration.yaml").unwrap(), Kind::Manifest);
    assert_eq!(
        classify("catalog/sources/sqlserver_dev.yaml").unwrap(),
        Kind::Source {
            name: "sqlserver_dev".into()
        }
    );
    assert_eq!(
        classify("catalog/campaigns/campana-inicial.yaml").unwrap(),
        Kind::Campaign {
            name: "campana-inicial".into()
        }
    );
    assert_eq!(
        classify("catalog/schedules/asesores-semanal.yaml").unwrap(),
        Kind::Schedule {
            name: "asesores-semanal".into()
        }
    );
}

#[test]
fn the_seed_steps_and_its_notes_are_allowed() {
    for p in [
        "seed/README.md",
        "seed/steps/0001-base.yaml",
        "seed/steps/0002_wider.yaml",
    ] {
        assert_eq!(classify(p).unwrap(), Kind::Seed, "{p}");
    }
    for p in [
        "seed/generate.py",
        "seed/steps/0001-base.sql",
        "seed/steps/sub/0001-base.yaml",
        "seed/README.yaml",
        "seed/data.yaml",
        "seed/steps/README.md",
        "seed/steps/.hidden.yaml",
    ] {
        refused(p);
    }
}

#[test]
fn a_database_definition_is_refused() {
    assert!(refused("dashboards/databases/Quality_results.yaml").contains("database"));
}

#[test]
fn anything_else_is_refused() {
    for p in [
        ".env",
        "catalog/.env",
        "seed/people.parquet",
        "catalog/datasets/people.csv",
        "scripts/import.yaml",
        "superset/export.zip",
        "catalog/rules/people/sub/Email.yaml",
        "catalog/rules/../datasets/people.yaml",
        "dashboards/report.html",
        "/catalog/datasets/people.yaml",
        "catalog/datasets/people one.yaml",
    ] {
        refused(p);
    }
}

#[test]
fn a_file_over_one_mebibyte_is_refused() {
    check_size("catalog/datasets/a.yaml", MAX_FILE).unwrap();
    assert!(matches!(
        check_size("catalog/datasets/a.yaml", MAX_FILE + 1),
        Err(Refusal::TooLarge { .. })
    ));
}

fn secret(text: &str) -> String {
    match secrets::check("dashboards/datasets/a.yaml", text) {
        Err(Refusal::Secret { kind, line, .. }) => {
            assert_eq!(line, 2, "the line is named");
            kind
        }
        other => panic!("{text:?}: expected Secret, got {other:?}"),
    }
}

#[test]
fn credentials_are_refused_by_key_and_by_shape() {
    assert!(secret("a: 1\npassword: hunter2\n").contains("password"));
    assert!(secret("a: 1\n \"sqlalchemy_uri\": \"trino://h/gold\",\n").contains("sqlalchemy_uri"));
    assert!(secret("a: 1\n  - token: abc\n").contains("token"));
    assert!(secret("a: 1\n-----BEGIN PRIVATE KEY-----\n").contains("PEM"));
    assert!(secret("a: 1\nx: ghp_abcdefghijklmnop\n").contains("GitHub"));
    assert!(secret("a: 1\nx: AKIAABCDEFGHIJKLMNOP\n").contains("AWS"));
    let jwt = "eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiJ4eHh4In0.c2lnbmF0dXJlc2ln";
    assert!(secret(&format!("a: 1\nx: {jwt}\n")).contains("JSON web token"));
    assert!(secret("a: 1\nurl: postgres://user:pw@db/x\n").contains("URL"));
}

#[test]
fn ordinary_rules_and_dashboards_pass() {
    let text = "dataset: people\n\
                rules:\n  - name: email is valid\n    check: email\n\
                password_hint_shown: false\n\
                secret: \"\"\n\
                token: null\n\
                url: https://example.test/path\n\
                note: AKIA is a prefix\n";
    secrets::check("catalog/rules/people/Email.yaml", text).unwrap();
}

#[test]
fn the_map_forms_documents_are_allowed() {
    use config_model::paths::{classify, Kind};
    assert_eq!(
        classify("catalog/dimensions.yaml").unwrap(),
        Kind::Dimensions
    );
    assert_eq!(classify("catalog/governed.yaml").unwrap(), Kind::Governed);
    assert!(classify("catalog/other.yaml").is_err());
}

#[test]
fn a_files_sources_formats_are_allowed_by_series() {
    use config_model::paths::{classify, Kind};
    assert_eq!(
        classify("catalog/sources/entregas/layouts/planos.yaml").unwrap(),
        Kind::Layouts {
            source: "entregas".into(),
            series: "planos".into()
        }
    );
    assert!(classify("catalog/sources/entregas/layouts/planos.txt").is_err());
    assert!(classify("catalog/sources/entregas/otros/planos.yaml").is_err());
    assert!(classify("catalog/sources/entregas/layouts/a/planos.yaml").is_err());
}
