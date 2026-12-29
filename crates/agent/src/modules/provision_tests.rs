//! `add` and `remove` of a module that gets secrets, a database and OIDC
//! clients (decision 0009, points 7 and 8), with the fake host and the
//! fake provision: a crash after each step converges, the core not
//! answering stops `add` at the clients, `remove` takes away and `add`
//! afterwards reuses, and an older core refuses.

use super::fake_provision::FakeProvision;
use super::tests::Fake;
use super::*;

/// Invented: a module with every 0009 key, and its provider.
const BI: &str = "requires: { capabilities: [{ name: sql-query, version: 1, protocols: [q] }] }\n\
    route: { path: /bi, service: web, port: 8088 }\nauth: oidc\n\
    menu: { label: { en: Analytics, es: Análisis }, requires: 'bi:Author' }\n\
    oidc:\n  people: { redirect_paths: [/bi/cb], role_claim: { name: bi_roles, values: { author: 'bi:Author' } } }\n  \
    machine: { capabilities: [sql-query] }\n\
    secrets: { uid: 1000, generate: [{ name: secret-key }] }\n\
    data: { databases: [{ name: bi, create: true }] }\n\
    permissions: { actions: [{ name: 'bi:Author', description: { en: Author, es: Autor } }] }\n";
const TRINO: &str = "provides: { capabilities: [{ name: sql-query, version: 1, protocols: [q], \
    properties: { token-audience: trino, endpoint: 'https://trino.{core}' } }] }\n";
const ALL: [&str; 4] = [
    "module-clients",
    "menu-requires",
    "module-permissions",
    "agent-audit",
];

fn fake() -> Fake {
    let mut f = Fake::new(&[("core", ""), ("query-trino", TRINO)]).with_index("bi", BI);
    f.provision = FakeProvision::with_features(&ALL);
    f
}

#[test]
fn add_provides_secrets_database_and_clients_before_the_module_starts() {
    let f = fake();
    add(&f, "bi").unwrap();
    let p = &f.provision;
    let password = p.secret_of("bi", "database-password").unwrap();
    let people = p.secret_of("bi", "oidc-people-secret").unwrap();
    let machine = p.secret_of("bi", "oidc-machine-secret").unwrap();
    assert!(p.secret_of("bi", "secret-key").is_some());
    assert_eq!(
        p.notes(),
        [
            format!("create_database bi {password} bi"),
            format!("put_clients bi Some({people:?}) Some({machine:?})"),
        ]
    );
    let env: Vec<String> = p.env.borrow()["bi"]
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    assert_eq!(
        env,
        [
            "QD_SECRETS_DIR=/opt/government-data/bi/secrets",
            "QD_CORE_NAME=qd-master",
            "QD_CORE_URL=https://qd-master/api",
            "QD_MACHINE_DIR=/opt/government-data/bi/machine",
            "QD_DB_HOST=app.qs-test.internal",
            "QD_DB_PORT=5432",
            "QD_DB_USER=bi",
            "QD_DB_NAME=bi",
            "QD_DB_CA_FILE=/opt/government-data/bi/ca.crt",
            "QD_OIDC_ISSUER=https://qd.example/auth",
            "QD_OIDC_HOST=qd.example",
            "QD_OIDC_PEOPLE_CLIENT_ID=bi",
            "QD_OIDC_MACHINE_CLIENT_ID=bi-machine",
            "QD_CAP_SQL_QUERY_URL=https://trino.qd-master",
            "QD_CAP_SQL_QUERY_HOST=trino.qd-master",
            "QD_CAP_SQL_QUERY_AUDIENCE=trino",
        ]
    );
    // Its copy of the machine's certificate belongs to secrets.uid.
    assert_eq!(*p.machine.borrow(), [("bi".to_string(), 1000)]);
    // No secret in .env.
    assert!(!env
        .iter()
        .any(|l| l.contains(&people) || l.contains(&password)));
    assert!(f.calls().ends_with(&[
        "up bi".to_string(),
        "routes".into(),
        "healthy bi".into(),
        "tell".into(),
        "report module_added 1.4.0 bi 1.0.0".into()
    ]));
    assert_eq!(p.event_names(), ["ModuleAdded succeeded"]);
    assert!(p.progress.borrow().is_empty());
}

#[test]
fn a_crash_before_each_step_and_add_again_converges_with_the_same_secrets() {
    let whole = fake();
    add(&whole, "bi").unwrap();
    let expected = whole.provision.secrets.borrow().clone();
    for step in [
        "prepared", "secrets", "database", "clients", "env", "started",
    ] {
        let f = fake();
        *f.provision.crash_at.borrow_mut() = Some(step.into());
        let err = add(&f, "bi").unwrap_err();
        assert!(err.contains("qd module add bi resumes it"), "{step}: {err}");
        assert_eq!(f.provision.event_names(), ["ModuleAdded failed"], "{step}");
        if step != "prepared" {
            assert_eq!(f.provision.progress.borrow()["bi"].operation, "adding");
        }
        let made = f.provision.secrets.borrow().clone();
        add(&f, "bi").unwrap();
        // Secrets made before the crash are kept, and nothing else is made
        // than an add without a crash makes.
        for (k, v) in &made {
            assert_eq!(f.provision.secrets.borrow()[k], *v, "{step}");
        }
        let keys: Vec<_> = f.provision.secrets.borrow().keys().cloned().collect();
        assert_eq!(keys, expected.keys().cloned().collect::<Vec<_>>(), "{step}");
        assert!(f.provision.progress.borrow().is_empty(), "{step}");
        assert!(
            f.calls().ends_with(&[
                "tell".to_string(),
                "report module_added 1.4.0 bi 1.0.0".into()
            ]),
            "{step}"
        );
    }
}

#[test]
fn a_core_that_does_not_answer_stops_add_at_the_clients() {
    let f = fake();
    *f.provision.core_down.borrow_mut() = true;
    let err = add(&f, "bi").unwrap_err();
    assert!(err.contains("stopped at clients"), "{err}");
    let report = f.calls().last().unwrap().clone();
    assert!(
        report.starts_with("report module_add_failed 1.4.0 bi 1.0.0 "),
        "{report}"
    );
    assert!(report.contains("does not answer"), "{report}");
    assert!(!f.calls().iter().any(|c| c.starts_with("up")));
    assert_eq!(f.provision.progress.borrow()["bi"].step, "clients");
    *f.provision.core_down.borrow_mut() = false;
    add(&f, "bi").unwrap();
    assert!(f.calls().contains(&"up bi".to_string()));
}

#[test]
fn remove_disables_and_takes_login_and_add_afterwards_reuses_everything() {
    let f = fake();
    add(&f, "bi").unwrap();
    let secrets = f.provision.secrets.borrow().clone();
    f.provision.notes.borrow_mut().clear();
    remove(&f, "bi").unwrap();
    assert_eq!(
        f.provision.notes(),
        ["disable_clients bi", "database_login bi false"]
    );
    assert!(f.provision.progress.borrow().is_empty());
    add(&f, "bi").unwrap();
    assert_eq!(*f.provision.secrets.borrow(), secrets);
    // The same password and secrets are sent again, which enables.
    let password = &secrets[&("bi".to_string(), "database-password".to_string())];
    assert!(f.provision.notes()[2].contains(password.as_str()));
    assert!(f.provision.notes()[3].starts_with("put_clients bi"));
    assert_eq!(
        f.provision.event_names(),
        [
            "ModuleAdded succeeded",
            "ModuleRemoved succeeded",
            "ModuleAdded succeeded"
        ]
    );
}

#[test]
fn a_core_that_does_not_answer_at_remove_leaves_the_clients_to_disable() {
    let f = fake();
    add(&f, "bi").unwrap();
    *f.provision.core_down.borrow_mut() = true;
    let warnings = remove(&f, "bi").unwrap();
    assert!(
        warnings[0].contains("the service disables them"),
        "{warnings:?}"
    );
    let left = f.provision.progress.borrow()["bi"].clone();
    assert_eq!(
        (left.operation.as_str(), left.step.as_str()),
        ("removing", "clients")
    );
    // An add afterwards enables them again and clears it.
    *f.provision.core_down.borrow_mut() = false;
    add(&f, "bi").unwrap();
    assert!(f.provision.progress.borrow().is_empty());
}

#[test]
fn remove_undoes_an_add_that_stopped() {
    let f = fake();
    *f.provision.core_down.borrow_mut() = true;
    add(&f, "bi").unwrap_err();
    *f.provision.core_down.borrow_mut() = false;
    remove(&f, "bi").unwrap();
    assert!(f.calls().contains(&"down bi".to_string()));
    assert!(f.provision.progress.borrow().is_empty());
}

#[test]
fn an_older_core_refuses_clients_and_permissions_before_anything_changes() {
    for (features, why) in [
        (
            &["menu-requires", "module-permissions"][..],
            "module-clients",
        ),
        (&["module-clients"][..], "module-permissions"),
    ] {
        let mut f = fake();
        f.provision = FakeProvision::with_features(features);
        let err = add(&f, "bi").unwrap_err();
        assert!(err.contains(why), "{err}");
        assert!(!f.calls().iter().any(|c| c.starts_with("pull")));
        assert!(f.provision.secrets.borrow().is_empty());
    }
    let mut f = fake();
    f.provision = FakeProvision::default();
    assert!(add(&f, "bi").unwrap_err().contains("does not answer"));
}

#[test]
fn a_consumed_capability_without_a_token_audience_is_refused() {
    let mut f = Fake::new(&[
        ("core", ""),
        (
            "query-trino",
            "provides: { capabilities: [{ name: sql-query, version: 1, protocols: [q] }] }\n",
        ),
    ])
    .with_index("bi", BI);
    f.provision = FakeProvision::with_features(&ALL);
    let err = add(&f, "bi").unwrap_err();
    assert!(err.contains("declares no token-audience"), "{err}");
}

#[test]
fn a_purge_under_way_refuses_add() {
    let f = fake();
    f.provision.progress.borrow_mut().insert(
        "bi".into(),
        Progress {
            operation: "purging".into(),
            version: "1.0.0".into(),
            step: "backup".into(),
        },
    );
    assert!(add(&f, "bi")
        .unwrap_err()
        .contains("purge of bi is under way"));
}

#[test]
fn a_module_with_secrets_only_needs_no_core_feature() {
    let f = Fake::new(&[("core", "")]).with_index(
        "cache",
        "secrets: { generate: [{ name: key, bytes: 16 }] }\n",
    );
    add(&f, "cache").unwrap();
    assert!(f.provision.secret_of("cache", "key").is_some());
    let env: Vec<String> = f.provision.env.borrow()["cache"]
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    assert_eq!(
        env,
        [
            "QD_SECRETS_DIR=/opt/government-data/cache/secrets",
            "QD_CORE_NAME=qd-master",
            "QD_CORE_URL=https://qd-master/api",
            "QD_MACHINE_DIR=/opt/government-data/cache/machine",
        ]
    );
    // Its copy of the machine's certificate, owned by its uid (0: none set).
    assert_eq!(*f.provision.machine.borrow(), [("cache".to_string(), 0)]);
}

#[test]
fn the_core_gets_its_secrets_alone_without_a_machine_copy_or_a_qd_line() {
    // The core's own module (as its package's manifest): its `.env` is the
    // installer's and its `QD_MACHINE_DIR` the source of every copy.
    let core = Manifest::parse(&format!(
        "name: {}\nversion: 1.3.0\nsecrets: {{ uid: 65532, generate: [{{ name: k }}] }}\n",
        crate::CORE
    ))
    .unwrap();
    assert!(provision::provides_anything(&core));
    let p = FakeProvision::default();
    for _ in 0..2 {
        provision::provision(&p, &core, &[], &[], &mut |_| Ok(())).unwrap();
    }
    assert!(p.secret_of(crate::CORE, "k").is_some());
    assert!(p.machine.borrow().is_empty());
    assert!(!p.env.borrow().contains_key(crate::CORE));
}

#[test]
fn a_new_version_gets_its_new_needs_and_twice_is_once() {
    let f = fake();
    add(&f, "bi").unwrap();
    let before = f.provision.secrets.borrow().clone();
    // The next version: a new redirect path, a new secret, a new database.
    let next = super::tests::manifest(
        "bi",
        &BI.replace("[/bi/cb]", "[/bi/cb, /bi/cb2]")
            .replace(
                "[{ name: secret-key }]",
                "[{ name: secret-key }, { name: cache-key }]",
            )
            .replace(
                "[{ name: bi, create: true }]",
                "[{ name: bi, create: true }, { name: bi_cache, create: true }]",
            ),
    )
    .unwrap();
    let p = &f.provision;
    p.notes.borrow_mut().clear();
    for _ in 0..2 {
        provision::provision(p, &next, &["trino".into()], &[], &mut |_| Ok(())).unwrap();
    }
    let secrets = p.secrets.borrow().clone();
    for (k, v) in &before {
        assert_eq!(&secrets[k], v, "kept: {k:?}");
    }
    assert_eq!(secrets.len(), before.len() + 1);
    assert!(p.secret_of("bi", "cache-key").is_some());
    let notes = p.notes();
    assert_eq!(notes.len(), 4);
    assert_eq!(notes[0], notes[2], "twice is once");
    assert!(notes[0].ends_with(" bi,bi_cache"), "{}", notes[0]);
    assert_eq!(notes[1], notes[3]);
}

/// An update's provision (the updater runs it for every new package)
/// sends the new version's role claim: the core replaces the stored one
/// (quality 0112 renamed the claim's actions in bi-superset's manifest).
#[test]
fn a_new_version_sends_its_new_role_claim() {
    let f = fake();
    add(&f, "bi").unwrap();
    let next = super::tests::manifest(
        "bi",
        &BI.replace(
            "values: { author: 'bi:Author' }",
            "values: { owner: 'bi:Owner', supervisor: 'bi:Supervisor' }",
        )
        .replace(
            "permissions: { actions: [{ name: 'bi:Author', description: { en: Author, es: Autor } }] }",
            "permissions: { actions: [{ name: 'bi:Author', description: { en: Author, es: Autor } }, \
             { name: 'bi:Owner', description: { en: Owner, es: Dueño } }, \
             { name: 'bi:Supervisor', description: { en: Supervisor, es: Supervisor } }] }",
        ),
    )
    .unwrap();
    let p = &f.provision;
    provision::provision(p, &next, &["trino".into()], &[], &mut |_| Ok(())).unwrap();
    let sent = p.sent.borrow();
    let claim = |i: usize| sent[i].people.as_ref().unwrap().role_claim.clone().unwrap();
    assert_eq!(claim(0).values.keys().collect::<Vec<_>>(), ["author"]);
    let new = claim(sent.len() - 1);
    assert_eq!(new.name, "bi_roles");
    assert_eq!(
        new.values.into_iter().collect::<Vec<_>>(),
        [
            ("owner".to_string(), "bi:Owner".to_string()),
            ("supervisor".to_string(), "bi:Supervisor".to_string())
        ]
    );
}

/// Invented: an orchestrator whose machine client asks for the core's own
/// audience beside its consumed capability's.
const ORCH: &str =
    "requires: { capabilities: [{ name: sql-query, version: 1, protocols: [q] }] }\n\
    oidc:\n  machine: { capabilities: [sql-query], audiences: [quality-jobs, trino] }\n";

#[test]
fn declared_audiences_and_the_requires_go_with_the_machine_client_and_are_shown() {
    let mut f = Fake::new(&[("core", ""), ("query-trino", TRINO)]).with_index("orch", ORCH);
    f.provision = FakeProvision::with_features(&ALL);
    let added = add(&f, "orch").unwrap();
    let sent = f.provision.sent.borrow();
    let machine = sent[0].machine.as_ref().unwrap();
    assert_eq!(machine.audiences, ["trino", "quality-jobs"], "each once");
    assert_eq!(machine.requires, ["sql-query"]);
    assert_eq!(
        added.gets,
        ["an OIDC machine client with the audiences: trino, quality-jobs"]
    );
}

#[test]
fn without_declared_audiences_the_machine_client_names_no_requires() {
    let f = fake();
    let added = add(&f, "bi").unwrap();
    let sent = f.provision.sent.borrow();
    let machine = sent[0].machine.as_ref().unwrap();
    assert_eq!(machine.audiences, ["trino"]);
    assert!(machine.requires.is_empty(), "the body every core reads");
    assert_eq!(
        added.gets,
        [
            "secret files: secret-key",
            "PostgreSQL role bi with databases: bi",
            "an OIDC client people sign in through",
            "an OIDC machine client with the audiences: trino",
        ]
    );
}
