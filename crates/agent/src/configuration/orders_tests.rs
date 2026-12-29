//! Orders from Settings with a fake host.

use std::cell::RefCell;

use base64::Engine as _;

use super::super::seed::SeedArgs;
use super::super::state::{ConfigPhase, Current};
use super::{carry_out, seed_args, OrderHost};
use crate::api::config_orders::{ConfigOrder, Passwords, SeedOrder};

#[derive(Default)]
struct Fake {
    staged: RefCell<Vec<(Vec<u8>, String, String)>>,
    phase: Option<ConfigPhase>,
    seeded: RefCell<Vec<SeedArgs>>,
}

impl OrderHost for Fake {
    fn stage(&self, bytes: &[u8], sha256: &str, operator: &str) -> Result<Current, String> {
        self.staged
            .borrow_mut()
            .push((bytes.to_vec(), sha256.into(), operator.into()));
        Ok(Current {
            version: "0.1.3".into(),
            sha256: sha256.into(),
            repository: "example-org/example-config".into(),
            source_tag: "v0.1.3".into(),
            source_commit: "ab".repeat(20),
            operator: operator.into(),
            phase: self.phase.unwrap_or(ConfigPhase::Staged),
            detail: String::new(),
            main_commit: None,
            dashboards: None,
            reported: false,
            staged: true,
            dashboards_request: None,
        })
    }
    fn seed(&self, a: &SeedArgs, p: &Passwords) -> (Result<Vec<String>, String>, Vec<String>) {
        self.seeded.borrow_mut().push(a.clone());
        assert_eq!(p.sql_password, "s3cret");
        (
            Ok(vec!["seed        configuration 0.1.3 sown".into()]),
            vec!["step 0001-base".into()],
        )
    }
}

fn upload(sums: &str) -> ConfigOrder {
    ConfigOrder {
        id: "o1".into(),
        kind: "upload".into(),
        by: "admin@example.org".into(),
        name: Some("configuration-0.1.3.tar.gz".into()),
        archive: Some(base64::engine::general_purpose::STANDARD.encode(b"bytes")),
        sums: Some(sums.into()),
        seed: None,
        passwords: None,
    }
}

#[test]
fn an_upload_is_staged_with_its_sums_line() {
    let host = Fake::default();
    let sha = config_model::sha256_hex(b"bytes");
    let o = carry_out(
        &host,
        &upload(&format!("{sha}  configuration-0.1.3.tar.gz\n")),
    );
    assert!(o.ok, "{o:?}");
    assert_eq!(o.version.as_deref(), Some("0.1.3"));
    let staged = host.staged.borrow();
    assert_eq!(staged[0].0, b"bytes");
    assert_eq!(staged[0].1, sha);
    assert_eq!(staged[0].2, "admin@example.org");
}

#[test]
fn an_upload_without_its_line_or_with_a_bad_name_is_refused() {
    let host = Fake::default();
    let o = carry_out(&host, &upload("00  other.tar.gz\n"));
    assert!(!o.ok && o.detail.contains("SHA256SUMS"), "{o:?}");
    let mut bad = upload("");
    bad.name = Some("../x.tar.gz".into());
    assert!(!carry_out(&host, &bad).ok);
    assert!(host.staged.borrow().is_empty());
}

#[test]
fn a_release_received_whole_is_not_staged() {
    let host = Fake {
        phase: Some(ConfigPhase::Approved),
        ..Fake::default()
    };
    let sha = config_model::sha256_hex(b"bytes");
    let o = carry_out(
        &host,
        &upload(&format!("{sha}  configuration-0.1.3.tar.gz\n")),
    );
    assert!(!o.ok);
    assert!(o.detail.contains("received whole"), "{}", o.detail);
}

#[test]
fn a_seed_takes_the_options_as_qd_config_seed_does() {
    let s = SeedOrder {
        server: "10.80.0.1".into(),
        port: Some(1433),
        source: Some("sqlserver".into()),
        dry_run: true,
        ..SeedOrder::default()
    };
    let a = seed_args(&s).unwrap();
    assert_eq!((a.server.as_str(), a.port), ("10.80.0.1", Some(1433)));
    assert_eq!(a.source.as_deref(), Some("sqlserver"));
    assert!(
        a.dry_run && a.yes,
        "every question answered: the page asked"
    );
    let bad = SeedOrder {
        server: "10.0.0.1; rm -rf /".into(),
        ..SeedOrder::default()
    };
    assert!(seed_args(&bad).is_err());
    let host = Fake::default();
    let order = ConfigOrder {
        id: "o2".into(),
        kind: "seed".into(),
        by: "admin@example.org".into(),
        name: None,
        archive: None,
        sums: None,
        seed: Some(s),
        passwords: Some(Passwords {
            sql_password: "s3cret".into(),
            reader_password: "r3ader".into(),
        }),
    };
    let o = carry_out(&host, &order);
    assert!(o.ok);
    assert_eq!(o.lines.len(), 2);
    let without = ConfigOrder {
        passwords: None,
        ..order
    };
    assert!(!carry_out(&host, &without).ok);
}

#[test]
fn the_kits_lines_never_carry_a_password() {
    let lines = vec![
        "login sa with s3cret failed".to_string(),
        "password=hunter2".to_string(),
    ];
    let m = super::super::seed::masked(&lines, &["s3cret"]);
    assert!(
        !m.iter()
            .any(|l| l.contains("s3cret") || l.contains("hunter2")),
        "{m:?}"
    );
}
