//! The `updater/v1` client against a local fake server: an HTTP/1.1
//! listener in this process that answers each call from a table and keeps
//! what it was sent.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_client::http::Https;
use updater::policy::Mode;
use updater::state::State;

use super::*;

/// What the fake server was sent: method, path and body.
pub(super) type Sent = Arc<Mutex<Vec<(String, String, String)>>>;

/// A server that answers `answers` (by method and path) and 404 otherwise.
pub(super) fn server(answers: &[(&str, u16, &str)]) -> (String, Sent) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let answers: Vec<(String, u16, String)> = answers
        .iter()
        .map(|(w, s, b)| ((*w).to_string(), *s, (*b).to_string()))
        .collect();
    let sent: Sent = Arc::default();
    let log = sent.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut parts = line.split_whitespace();
            let (method, path) = (
                parts.next().unwrap_or("").to_string(),
                parts.next().unwrap_or("").to_string(),
            );
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = header.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        length = v.trim().parse().unwrap();
                    }
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let what = format!("{method} {path}");
            let (status, answer) = answers
                .iter()
                .find(|(w, _, _)| *w == what)
                .map_or((404, String::new()), |(_, s, b)| (*s, b.clone()));
            log.lock()
                .unwrap()
                .push((method, path, String::from_utf8(body).unwrap()));
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    (base, sent)
}

pub(super) fn api(base: &str) -> UpdaterApi {
    UpdaterApi::new(base, Box::new(Https::default()))
}

#[test]
fn the_state_is_put_as_the_state_file_s_document() {
    let (base, sent) = server(&[("PUT /updater/v1/state", 204, "")]);
    let state = State::new("1.3.0");
    api(&base).put_state(&state).unwrap();
    let sent = sent.lock().unwrap();
    assert_eq!(sent[0].1, "/updater/v1/state");
    let body: serde_json::Value = serde_json::from_str(&sent[0].2).unwrap();
    assert_eq!(body, serde_json::to_value(&state).unwrap());
}

#[test]
fn orders_are_read_and_without_an_answer_it_is_approval_and_no_request() {
    let (base, _) = server(&[(
        "GET /updater/v1/orders",
        200,
        r#"{"policy":{"mode":"automatic","paused":false},"request":{"id":"r-1"}}"#,
    )]);
    let o = api(&base).orders();
    assert_eq!(o.policy.mode, Mode::Automatic);
    assert_eq!(o.request.unwrap().id, "r-1");

    let (base, _) = server(&[("GET /updater/v1/orders", 500, r#"{"error":"busy"}"#)]);
    assert_eq!(api(&base).orders(), Orders::default());
    let (base, _) = server(&[("GET /updater/v1/orders", 200, "not json")]);
    assert_eq!(api(&base).orders(), Orders::default());
    assert_eq!(api(&closed()).orders(), Orders::default());
}

#[test]
fn maintenance_is_entered_for_a_time_and_left() {
    let (base, sent) = server(&[("PUT /updater/v1/maintenance", 200, "{}")]);
    let a = api(&base);
    a.maintenance(Some("updating to 1.4.0"), Duration::from_secs(7200))
        .unwrap();
    a.maintenance(None, Duration::ZERO).unwrap();
    let sent = sent.lock().unwrap();
    let body = |i: usize| serde_json::from_str::<serde_json::Value>(&sent[i].2).unwrap();
    assert_eq!(
        body(0),
        json!({"active": true, "reason": "updating to 1.4.0", "secs": 7200})
    );
    assert_eq!(body(1), json!({"active": false}));
}

#[test]
fn the_drain_is_asked_with_its_horizon() {
    let (base, sent) = server(&[(
        "GET /updater/v1/drain?horizon_secs=900",
        200,
        r#"{"drained":false,"running":2,"deploying":1,"scheduled_soon":3}"#,
    )]);
    let d = api(&base).drain(Duration::from_secs(900)).unwrap();
    assert_eq!(
        d,
        Drain {
            drained: false,
            running: 2,
            deploying: 1,
            scheduled_soon: 3
        }
    );
    assert_eq!(
        sent.lock().unwrap()[0].1,
        "/updater/v1/drain?horizon_secs=900"
    );
    let (base, _) = server(&[("GET /updater/v1/drain?horizon_secs=1", 200, "{}")]);
    assert!(api(&base)
        .drain(Duration::from_secs(1))
        .unwrap_err()
        .contains("drained"));
}

#[test]
fn the_version_that_answers_is_read_and_a_refusal_says_why() {
    let (base, _) = server(&[("GET /updater/v1/version", 200, r#"{"version":"1.4.0"}"#)]);
    assert_eq!(api(&base).version().unwrap(), "1.4.0");
    let (base, _) = server(&[("GET /updater/v1/version", 503, r#"{"error":"starting"}"#)]);
    let err = api(&base).version().unwrap_err();
    assert!(err.contains("503 starting"), "{err}");
    let (base, _) = server(&[("GET /updater/v1/version", 200, r#"{"version":""}"#)]);
    assert!(api(&base).version().is_err());
}

#[test]
fn the_installed_modules_are_put_whole() {
    let (base, sent) = server(&[("PUT /updater/v1/modules", 204, "")]);
    let manifest = |text: &str| module_manifest::Manifest::parse(text).unwrap();
    let orchestrator =
        manifest("name: orchestrator\nversion: 2.0.1\ndrain: { path: /internal/drain }\n");
    let docs = manifest(
        "name: docs\nversion: 0.2.0\nroute: { path: /docs, service: web, port: 8080 }\n\
         auth: forward\nmenu: { label: { en: User guide, es: Guía de usuario }, \
         path: { en: /docs/, es: /docs/es/ } }\n",
    );
    let none = Features::default();
    let modules = [
        InstalledModule::new("orchestrator", "2.0.1", Some(&orchestrator), &none),
        InstalledModule::new("core", "1.4.0", None, &none),
        InstalledModule::new("docs", "0.2.0", Some(&docs), &none),
    ];
    api(&base).put_modules(&modules).unwrap();
    let sent = sent.lock().unwrap();
    assert_eq!(
        (sent[0].0.as_str(), sent[0].1.as_str()),
        ("PUT", "/updater/v1/modules")
    );
    let body: Value = serde_json::from_str(&sent[0].2).unwrap();
    assert_eq!(
        body,
        json!({"modules": [
            {"name": "orchestrator", "version": "2.0.1", "drain_path": "/internal/drain",
             "route_path": null, "menu": null},
            {"name": "core", "version": "1.4.0", "drain_path": null,
             "route_path": null, "menu": null},
            {"name": "docs", "version": "0.2.0", "drain_path": null, "route_path": "/docs",
             "menu": {"label": {"en": "User guide", "es": "Guía de usuario"},
                      "path": {"en": "/docs/", "es": "/docs/es/"}}},
        ]})
    );
    let (base, _) = server(&[("PUT /updater/v1/modules", 400, r#"{"error":"bad module"}"#)]);
    let err = api(&base).put_modules(&[]).unwrap_err();
    assert!(err.contains("400 bad module"), "{err}");
    // An HTTP error is an answer.
    assert!(!no_answer(&err), "{err}");
}

#[test]
fn the_menu_frame_goes_to_the_core_as_the_manifest_declares_it() {
    let board = module_manifest::Manifest::parse(
        "name: board\nversion: 1.0.0\nroute: { path: /board, service: web, port: 3000 }\n\
         menu:\n  label: { en: Board, es: Tablero }\n  frame:\n    \
         theme: { values: { light: default }, storage: { theme-mode: '{theme}' } }\n    \
         lang: { request: { method: PATCH, path: api/prefs, body: { language: '{lang}' } }, \
         reload: true }\n",
    )
    .unwrap();
    let m = InstalledModule::new("board", "1.0.0", Some(&board), &Features::default());
    let body = serde_json::to_value(&m).unwrap();
    assert_eq!(
        body["menu"]["frame"],
        json!({
            "theme": {"values": {"light": "default"}, "storage": {"theme-mode": "{theme}"},
                      "reload": false},
            "lang": {"request": {"method": "PATCH", "path": "api/prefs",
                                 "body": {"language": "{lang}"}},
                     "reload": true},
        })
    );
    // Without one, the menu has no `frame` (the other test's body).
    let plain = BI.replace(", requires: 'bi:Author'", "");
    let plain = module_manifest::Manifest::parse(&plain).unwrap();
    let m = InstalledModule::new("bi", "1.0.0", Some(&plain), &Features::default());
    let body = serde_json::to_value(&m).unwrap();
    assert!(body["menu"].get("frame").is_none(), "{body}");
}

#[test]
fn the_frame_bar_goes_to_the_core_with_its_optional_parts_left_out() {
    let parse = |bar: &str| {
        module_manifest::Manifest::parse(&format!(
            "name: board\nversion: 1.0.0\nroute: {{ path: /board, service: web, port: 3000 }}\n\
             menu:\n  label: {{ en: Board, es: Tablero }}\n  frame:\n    bar: {bar}\n"
        ))
        .unwrap()
    };
    let body = |m: &module_manifest::Manifest| {
        let m = InstalledModule::new("board", "1.0.0", Some(m), &Features::default());
        serde_json::to_value(&m).unwrap()
    };
    let full = parse("{ selector: header, hide: ['header > :last-child', '#x'], room: 10 }");
    assert_eq!(
        body(&full)["menu"]["frame"],
        json!({"bar": {"selector": "header", "hide": ["header > :last-child", "#x"],
                       "room": 10}})
    );
    let bare = parse("{ selector: 'header:not(.page-header)' }");
    assert_eq!(
        body(&bare)["menu"]["frame"],
        json!({"bar": {"selector": "header:not(.page-header)"}})
    );
}

/// A module with a menu condition and permissions (invented).
const BI: &str = "name: bi\nversion: 1.0.0\nroute: { path: /bi, service: web, port: 8080 }\n\
    menu: { label: { en: BI, es: BI }, requires: 'bi:Author' }\n\
    permissions:\n  actions: [{ name: 'bi:Author', description: { en: Author, es: Autor } }]\n";

#[test]
fn a_menu_condition_and_permissions_go_to_a_core_that_has_their_features() {
    let bi = module_manifest::Manifest::parse(BI).unwrap();
    // An older core: no menu (hidden from everyone), no permissions.
    let older = InstalledModule::new("bi", "1.0.0", Some(&bi), &Features::default());
    assert_eq!(
        (older.menu.as_ref(), older.permissions.as_ref()),
        (None, None)
    );
    let body = serde_json::to_value(&older).unwrap();
    assert!(body.get("permissions").is_none(), "{body}");
    let features = Features(
        ["menu-requires", "module-permissions"]
            .map(String::from)
            .into(),
    );
    let newer = InstalledModule::new("bi", "1.0.0", Some(&bi), &features);
    let body = serde_json::to_value(&newer).unwrap();
    assert_eq!(body["menu"]["requires"], "bi:Author");
    assert_eq!(body["permissions"]["actions"][0]["name"], "bi:Author");
    assert_eq!(
        body["permissions"]["actions"][0]["description"]["es"],
        "Autor"
    );
    assert_eq!(body["permissions"]["policies"], json!([]));
    // A menu without a condition is sent to any core, without `requires`.
    let plain = BI.replace(", requires: 'bi:Author'", "");
    let plain = module_manifest::Manifest::parse(&plain).unwrap();
    let m = InstalledModule::new("bi", "1.0.0", Some(&plain), &Features::default());
    let body = serde_json::to_value(&m).unwrap();
    assert!(body["menu"].get("requires").is_none(), "{body}");
}

#[test]
fn a_menu_requiring_any_of_several_goes_only_to_a_core_that_reads_lists() {
    let any = BI.replace(
        "requires: 'bi:Author'",
        "requires: ['other:View', 'bi:Author']",
    );
    let any = module_manifest::Manifest::parse(&any).unwrap();
    let one_only = Features(["menu-requires"].map(String::from).into());
    let m = InstalledModule::new("bi", "1.0.0", Some(&any), &one_only);
    assert!(
        m.menu.is_none(),
        "hidden from everyone, never shown to everyone"
    );
    let lists = Features(
        ["menu-requires", "menu-requires-any"]
            .map(String::from)
            .into(),
    );
    let m = InstalledModule::new("bi", "1.0.0", Some(&any), &lists);
    let body = serde_json::to_value(&m).unwrap();
    assert_eq!(body["menu"]["requires"], json!(["other:View", "bi:Author"]));
}

#[test]
fn words_and_a_landing_go_to_a_core_that_takes_them_and_the_defaults_to_one_that_does_not() {
    let owned = BI
        .replace(
            "requires: 'bi:Author' }",
            "requires: 'bi:Author', landing: { actions: ['bi:Author'], path: { en: /bi/own/, es: /bi/own/ } } }",
        )
        .replace(
            "permissions:\n",
            "permissions:\n  labels: { en: { owner: owner }, es: { owner: responsable } }\n",
        )
        .replace("{ en: Author, es: Autor }", "{ en: 'As {{owner}}', es: '{{Owner}}' }");
    let owned = module_manifest::Manifest::parse(&owned).unwrap();
    let base = ["menu-requires", "module-permissions"].map(String::from);
    let older = InstalledModule::new("bi", "1.0.0", Some(&owned), &Features(base.clone().into()));
    let body = serde_json::to_value(&older).unwrap();
    assert!(body["menu"].get("landing").is_none(), "{body}");
    assert!(body["permissions"].get("labels").is_none(), "{body}");
    let said = &body["permissions"]["actions"][0]["description"];
    assert_eq!(
        (said["en"].as_str(), said["es"].as_str()),
        (Some("As owner"), Some("Responsable"))
    );
    let mut all: Vec<String> = base.to_vec();
    all.extend(["menu-landing", "module-labels"].map(String::from));
    let newer = InstalledModule::new(
        "bi",
        "1.0.0",
        Some(&owned),
        &Features(all.into_iter().collect()),
    );
    let body = serde_json::to_value(&newer).unwrap();
    assert_eq!(body["menu"]["landing"]["actions"], json!(["bi:Author"]));
    assert_eq!(body["permissions"]["labels"]["es"]["owner"], "responsable");
    assert_eq!(
        body["permissions"]["actions"][0]["description"]["en"],
        "As {{owner}}"
    );
}

#[test]
fn the_features_are_read_and_a_core_without_them_has_none() {
    let (base, _) = server(&[(
        "GET /updater/v1/version",
        200,
        r#"{"version":"1.5.0","features":["menu-requires","module-clients"]}"#,
    )]);
    let f = api(&base).features().unwrap();
    assert!(f.has(Features::MENU_REQUIRES) && f.has(Features::MODULE_CLIENTS));
    assert!(!f.has(Features::AGENT_AUDIT));
    let (base, _) = server(&[("GET /updater/v1/version", 200, r#"{"version":"1.4.0"}"#)]);
    assert_eq!(api(&base).features().unwrap(), Features::default());
    assert!(no_answer(&api(&closed()).features().unwrap_err()));
}

#[test]
fn a_module_s_replica_is_asked_and_a_core_without_the_route_is_an_error() {
    let (base, sent) = server(&[(
        "GET /updater/v1/modules/lake-rustfs/replica",
        200,
        r#"{"state":"behind"}"#,
    )]);
    assert_eq!(
        api(&base).replica("lake-rustfs").unwrap(),
        ReplicaState::Behind
    );
    assert_eq!(
        sent.lock().unwrap()[0].1,
        "/updater/v1/modules/lake-rustfs/replica"
    );
    let (base, _) = server(&[(
        "GET /updater/v1/modules/lake-rustfs/replica",
        200,
        r#"{"state":"resyncing"}"#,
    )]);
    assert_eq!(
        api(&base).replica("lake-rustfs").unwrap(),
        ReplicaState::Unknown
    );
    let (base, _) = server(&[("GET /updater/v1/modules/lake-rustfs/replica", 200, "{}")]);
    let err = api(&base).replica("lake-rustfs").unwrap_err();
    assert!(err.contains("no `state`"), "{err}");
    // An older core has no such route.
    let (base, _) = server(&[]);
    assert!(api(&base).replica("lake-rustfs").is_err());
}

#[test]
fn a_module_says_the_capabilities_it_provides_and_none_is_not_sent() {
    let lake = module_manifest::Manifest::parse(
        "name: lake-rustfs\nversion: 0.1.0\nprovides:\n  capabilities:\n    \
         - { name: lake, version: 1, protocols: [s3] }\n",
    )
    .unwrap();
    let m = InstalledModule::new("lake-rustfs", "0.1.0", Some(&lake), &Features::default());
    let body = serde_json::to_value(&m).unwrap();
    assert_eq!(body["provides"], json!(["lake"]));
    let docs = InstalledModule::new("docs", "0.2.0", None, &Features::default());
    let body = serde_json::to_value(&docs).unwrap();
    assert!(body.get("provides").is_none(), "{body}");
}

#[test]
fn a_module_tells_its_internal_hosts_and_its_capabilities_properties() {
    let observability = module_manifest::Manifest::parse(
        "name: observability\nversion: 0.1.0\nprovides:\n  capabilities:\n    \
         - { name: metrics, version: 1, protocols: [prometheus-query],\n        \
         properties: { host-prefix: mimir, query-path: /prometheus } }\n\
         internal_hosts:\n  - { prefix: mimir, service: gate, port: 8443 }\n",
    )
    .unwrap();
    let m = InstalledModule::new(
        "observability",
        "0.1.0",
        Some(&observability),
        &Features::default(),
    );
    let body = serde_json::to_value(&m).unwrap();
    assert_eq!(
        body["internal_hosts"],
        json!([{ "prefix": "mimir", "service": "gate", "port": 8443 }])
    );
    assert_eq!(
        body["capabilities"],
        json!([{ "name": "metrics", "version": 1,
            "properties": { "host-prefix": "mimir", "query-path": "/prometheus" } }])
    );
    let docs = InstalledModule::new("docs", "0.2.0", None, &Features::default());
    let body = serde_json::to_value(&docs).unwrap();
    assert!(body.get("internal_hosts").is_none() && body.get("capabilities").is_none());
}

#[test]
fn a_module_s_roles_are_sent_as_the_core_reads_them_and_none_is_not_sent() {
    use crate::module_roles::ModuleRole;
    let mut m = InstalledModule::new("lake-rustfs", "0.2.1", None, &Features::default());
    assert!(serde_json::to_value(&m).unwrap().get("roles").is_none());
    let image = format!("r.example/lake/rustfs@sha256:{}", "a".repeat(64));
    m.roles = vec![ModuleRole {
        name: "lake".into(),
        strategy: "all".into(),
        services: vec!["rustfs".into()],
        images: vec![image.clone()],
        files: vec![crate::role_files::RoleFile::new(
            "compose.yml",
            b"services: {}\n",
            false,
        )],
        env: [("IMAGE_RUSTFS".to_string(), image.clone())].into(),
        uid: 10001,
        every_machine: false,
    }];
    let body = serde_json::to_value(&m).unwrap();
    assert_eq!(
        body["roles"],
        json!([{
            "name": "lake",
            "strategy": "all",
            "services": ["rustfs"],
            "images": [image],
            "files": [{
                "path": "compose.yml",
                "sha256": "fa6ccea1ca4e3a031d9e99f25cc05db803aa9bac642c000ddab14f6d9da54b52",
                "content_base64": "c2VydmljZXM6IHt9Cg==",
                "executable": false,
            }],
            "env": { "IMAGE_RUSTFS": image },
            "uid": 10001,
        }])
    );
}

#[test]
fn an_api_that_does_not_answer_fails_every_call_but_orders() {
    let a = api(&closed());
    let err = a.version().unwrap_err();
    assert!(err.contains("does not answer") && no_answer(&err), "{err}");
    assert!(no_answer(&a.put_modules(&[]).unwrap_err()));
    assert!(a.put_state(&State::new("1.0.0")).is_err());
    assert!(a.maintenance(None, Duration::ZERO).is_err());
    assert!(a.drain(Duration::ZERO).is_err());
    assert!(a.put_modules(&[]).is_err());
}

/// An address where nothing listens.
pub(super) fn closed() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    base
}

#[test]
fn an_update_is_requested_and_a_refusal_says_why() {
    let filed = r#"{"id":"r-9","at":"2026-11-22T10:00:00Z","by":"updater"}"#;
    let (base, sent) = server(&[("POST /updater/v1/request", 202, filed)]);
    assert_eq!(api(&base).request_update().unwrap(), "r-9");
    let sent = sent.lock().unwrap();
    assert_eq!((sent[0].0.as_str(), sent[0].2.as_str()), ("POST", "{}"));

    let busy = r#"{"error":"an update is in progress"}"#;
    let (base, _) = server(&[("POST /updater/v1/request", 409, busy)]);
    let err = api(&base).request_update().unwrap_err();
    assert!(err.contains("409 an update is in progress"), "{err}");
    let (base, _) = server(&[]);
    let err = api(&base).request_update().unwrap_err();
    assert!(err.contains("answered 404"), "an older core: {err}");
    assert!(no_answer(&api(&closed()).request_update().unwrap_err()));
}

#[test]
fn the_registry_token_is_put_and_a_refusal_does_not_repeat_it() {
    use crate::registry::{RegistryToken, TokenSink};
    use chrono::TimeZone;
    let token = RegistryToken {
        host: "1.dkr.ecr.us-east-1.amazonaws.com".into(),
        username: "AWS".into(),
        password: "secret-password".into(),
        expires_at: chrono::Utc
            .with_ymd_and_hms(2026, 11, 25, 18, 0, 0)
            .unwrap(),
    };
    let (base, sent) = server(&[("PUT /updater/v1/registry", 204, "")]);
    api(&base).put_registry(&token).unwrap();
    let sent = sent.lock().unwrap();
    let body: serde_json::Value = serde_json::from_str(&sent[0].2).unwrap();
    assert_eq!(
        body,
        json!({
            "host": "1.dkr.ecr.us-east-1.amazonaws.com",
            "username": "AWS",
            "password": "secret-password",
            "expires_at": "2026-11-25T18:00:00Z",
        })
    );
    let (base, _) = server(&[(
        "PUT /updater/v1/registry",
        400,
        r#"{"error":"expires_at: too far"}"#,
    )]);
    let err = api(&base).put_registry(&token).unwrap_err();
    assert!(err.contains("400 expires_at: too far"), "{err}");
    assert!(!err.contains("secret-password"));
}

#[test]
fn whether_the_core_holds_a_registry_token_is_read_from_its_version() {
    use crate::registry::TokenSink;
    let held = r#"{"version":"1.3.10","features":[],"registry_token":true}"#;
    let (base, _) = server(&[("GET /updater/v1/version", 200, held)]);
    assert_eq!(api(&base).holds_token(), Ok(Some(true)));
    let none = r#"{"version":"1.3.10","features":[],"registry_token":false}"#;
    let (base, _) = server(&[("GET /updater/v1/version", 200, none)]);
    assert_eq!(api(&base).holds_token(), Ok(Some(false)));
    let older = r#"{"version":"1.3.9","features":[]}"#;
    let (base, _) = server(&[("GET /updater/v1/version", 200, older)]);
    assert_eq!(
        api(&base).holds_token(),
        Ok(None),
        "an older core does not say"
    );
    assert!(api(&closed()).holds_token().is_err());
}

#[test]
fn a_module_s_role_secrets_are_put_and_an_error_names_no_value() {
    use crate::module_secrets::Secret;
    use crate::role_secrets::RoleSecrets;
    let mut body = RoleSecrets::default();
    body.roles.insert(
        "trino-worker".into(),
        [("shared".to_string(), Secret::new("invented-value".into()))].into(),
    );
    let path = "PUT /updater/v1/modules/engine-trino/role-secrets";
    let (base, sent) = server(&[(path, 204, "")]);
    api(&base).put_role_secrets("engine-trino", &body).unwrap();
    let got: serde_json::Value = serde_json::from_str(&sent.lock().unwrap()[0].2).unwrap();
    assert_eq!(
        got,
        json!({ "roles": { "trino-worker": { "shared": "invented-value" } } })
    );
    let (base, _) = server(&[(path, 400, r#"{"error":"roles: no such role"}"#)]);
    let err = api(&base)
        .put_role_secrets("engine-trino", &body)
        .unwrap_err();
    assert!(err.contains("400 roles: no such role"), "{err}");
    assert!(!err.contains("invented-value"));
    assert!(api(&base).put_role_secrets("../x", &body).is_err());
}

#[test]
fn a_module_s_removal_path_is_sent_and_none_is_left_out() {
    let text = "name: orchestrator\nversion: 1.0.0\nremoval: { path: /internal/removal }\n";
    let m = module_manifest::Manifest::parse(text).unwrap();
    let told = InstalledModule::new("orchestrator", "1.0.0", Some(&m), &Features::default());
    let body = serde_json::to_value(&told).unwrap();
    assert_eq!(body["removal_path"], "/internal/removal");
    let plain = InstalledModule::new("docs", "0.2.0", None, &Features::default());
    assert!(serde_json::to_value(&plain)
        .unwrap()
        .get("removal_path")
        .is_none());
}

#[test]
fn the_configuration_goes_to_the_module_that_takes_the_catalog() {
    let (base, sent) = server(&[(
        "GET /modules/quality/updater/v1/configuration",
        200,
        r#"{"releases": []}"#,
    )]);
    let at = ModuleAt {
        module: "quality".into(),
        path: "/updater/v1/configuration".into(),
    };
    let overview = api(&format!("{base}/api")).configuration(&at).unwrap();
    assert!(overview.releases.is_empty());
    let sent = sent.lock().unwrap();
    assert_eq!(sent[0].1, "/modules/quality/updater/v1/configuration");
}

#[test]
fn the_joined_machines_are_read_with_their_state() {
    use updater::engine::{Machine, MachineState};
    let (base, _) = server(&[(
        "GET /updater/v1/machines/rollout",
        200,
        r#"{"machines":[
            {"name":"lake-1","role":"lake","required":true,"state":"failed","detail":"x","logs":"Last lines of lake-rustfs-gate-1:\nboom","revision":"r"},
            {"name":"w","role":"trino-worker","required":false,"state":"resting","revision":"r"}]}"#,
    )]);
    assert_eq!(
        api(&base).rollout().unwrap(),
        [
            Machine {
                name: "lake-1".into(),
                role: "lake".into(),
                required: true,
                state: MachineState::Failed("x".into()),
                logs: Some("Last lines of lake-rustfs-gate-1:\nboom".into()),
            },
            Machine {
                name: "w".into(),
                role: "trino-worker".into(),
                required: false,
                state: MachineState::Other("resting".into()),
                logs: None,
            },
        ]
    );
    let (base, _) = server(&[]);
    assert!(api(&base).rollout().is_err(), "an older core");
}

#[test]
fn the_rollouts_clocks_are_the_fresh_reports_of_machines_not_offline() {
    let now = chrono::Utc::now();
    let at = |mins: i64| (now - chrono::Duration::minutes(mins)).to_rfc3339();
    let v = serde_json::json!({ "machines": [
        { "name": "lake-1", "state": "current",
          "clock": { "offset_ms": -70_250, "synchronized": false, "reported_at": at(1) } },
        { "name": "trino-worker", "state": "current",
          "clock": { "offset_ms": 4, "synchronized": null, "reported_at": at(0) } },
        { "name": "lake-2", "state": "offline",
          "clock": { "offset_ms": 0, "synchronized": true, "reported_at": at(1) } },
        { "name": "old", "state": "current",
          "clock": { "offset_ms": 0, "synchronized": true, "reported_at": at(9) } },
        { "name": "legacy", "state": "legacy" }
    ]});
    let clocks = super::clocks_of(&v, now);
    assert_eq!(
        clocks,
        [
            crate::machine_clock::MachineClock {
                name: "lake-1".into(),
                offset_ms: -70_250,
                synchronized: Some(false)
            },
            crate::machine_clock::MachineClock {
                name: "trino-worker".into(),
                offset_ms: 4,
                synchronized: None
            },
        ]
    );
}
