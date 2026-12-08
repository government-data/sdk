//! `menu.frame`: how a module's app follows the shell's theme and language
//! (decision 0094 of the core). The modules are invented.

use module_manifest::{Manifest, ManifestError, Method};

fn manifest(frame: &str) -> Result<Manifest, ManifestError> {
    Manifest::parse(&format!(
        "name: board\nversion: 1.0.0\nroute: {{ path: /board, service: web, port: 3000 }}\n\
         menu:\n  label: {{ en: Board, es: Tablero }}\n  frame:\n{frame}"
    ))
}

fn refused(frame: &str, why: &str) {
    match manifest(frame) {
        Err(ManifestError::Invalid(w)) => assert!(w.contains(why), "{frame}: {w}"),
        other => panic!("{frame}: expected Invalid, got {other:?}"),
    }
}

fn malformed(frame: &str) {
    match manifest(frame) {
        Err(ManifestError::Malformed(_)) => {}
        other => panic!("{frame}: expected Malformed, got {other:?}"),
    }
}

/// Storage for the theme, a request and a reload for the language.
const FULL: &str = "    theme:\n      values: { light: default }\n      \
    storage: { theme-mode: '{theme}', 'app:theme': 'x-{theme}' }\n    lang:\n      \
    values: { es: es-ES, en: en-US }\n      request:\n        method: PATCH\n        \
    path: api/user/preferences\n        body: { language: '{lang}', fixed: 'yes' }\n      \
    reload: true\n";

#[test]
fn a_module_declares_how_its_app_follows_the_shell() {
    let m = manifest(FULL).unwrap();
    assert!(m.unknown_keys.is_empty(), "{:?}", m.unknown_keys);
    let frame = m.menu.unwrap().frame.unwrap();
    let theme = frame.theme.unwrap();
    assert_eq!(theme.values["light"], "default");
    assert_eq!(theme.storage["theme-mode"], "{theme}");
    assert_eq!((theme.request, theme.reload), (None, false));
    let lang = frame.lang.unwrap();
    let request = lang.request.unwrap();
    assert_eq!(request.method, Method::Patch);
    assert_eq!(request.path, "api/user/preferences");
    assert_eq!(request.body.unwrap()["language"], "{lang}");
    assert!(lang.reload);
}

#[test]
fn every_part_is_optional() {
    let m = manifest("    lang:\n      request: { method: GET, path: 'lang/{lang}' }\n").unwrap();
    let frame = m.menu.unwrap().frame.unwrap();
    assert_eq!(frame.theme, None);
    let lang = frame.lang.unwrap();
    assert!(lang.values.is_empty() && lang.storage.is_empty() && !lang.reload);
    assert_eq!(lang.request.unwrap().body, None);
    assert!(manifest("    {}\n").is_ok());
}

#[test]
fn only_the_shells_values_are_mapped() {
    refused("    theme: { values: { auto: x } }\n", "light, dark");
    refused("    theme: { values: { es: x } }\n", "light, dark");
    refused("    lang: { values: { fr: fr-FR } }\n", "es, en");
    refused("    lang: { values: { es: '' } }\n", "printable");
}

#[test]
fn storage_keys_have_a_shape_and_a_limit() {
    refused("    theme: { storage: { 'a b': x } }\n", "letters, digits");
    refused("    theme: { storage: { '': x } }\n", "letters, digits");
    let long = "k".repeat(65);
    refused(
        &format!("    theme: {{ storage: {{ {long}: x }} }}\n"),
        "1 to 64",
    );
    assert!(manifest(&format!(
        "    theme: {{ storage: {{ {}: x }} }}\n",
        &long[1..]
    ))
    .is_ok());
    refused(
        "    theme: { storage: { a: x, b: x, c: x, d: x, e: x } }\n",
        "at most 4",
    );
}

#[test]
fn the_cores_keys_cannot_be_declared() {
    refused(
        "    theme: { storage: { starlight-theme: x } }\n",
        "the core's",
    );
    refused("    lang: { storage: { orq.lang: x } }\n", "the core's");
    refused("    lang: { storage: { qd.lang: x } }\n", "the core's");
    assert!(manifest("    lang: { storage: { qdx.lang: x } }\n").is_ok());
}

#[test]
fn templates_take_their_own_placeholder_only() {
    refused("    theme: { storage: { a: '{lang}' } }\n", "{theme}");
    refused("    lang: { storage: { a: '{theme}' } }\n", "{lang}");
    refused("    lang: { storage: { a: '{lang' } }\n", "{lang}");
    refused("    lang: { storage: { a: 'x}' } }\n", "{lang}");
    refused(
        "    lang: { request: { method: GET, path: 'a/{theme}' } }\n",
        "request.path",
    );
    refused(
        "    lang: { request: { method: PUT, path: a, body: { l: '{user}' } } }\n",
        "request.body.l",
    );
}

#[test]
fn the_request_stays_under_the_route() {
    for path in [
        "/api/x",
        "https://evil.test/x",
        "//evil.test/x",
        "a/../../x",
        "..",
        "a//b",
        "a\\\\b",
        "a b",
        "",
    ] {
        refused(
            &format!("    lang: {{ request: {{ method: GET, path: \"{path}\" }} }}\n"),
            "request.path",
        );
    }
    assert!(manifest("    lang: { request: { method: POST, path: 'set?l={lang}' } }\n").is_ok());
}

#[test]
fn a_method_or_body_outside_the_rules_is_malformed() {
    malformed("    lang: { request: { method: DELETE, path: a } }\n");
    malformed("    lang: { request: { method: get, path: a } }\n");
    malformed("    lang: { request: { method: PUT, path: a, body: { a: { b: c } } } }\n");
    malformed("    lang: { request: { method: PUT, path: a, body: [a] } }\n");
}

#[test]
fn transient_parameters_have_a_shape_and_a_limit() {
    let m = manifest("    transient: [timezone, var-x.y_z]\n").unwrap();
    assert!(m.unknown_keys.is_empty(), "{:?}", m.unknown_keys);
    let frame = m.menu.unwrap().frame.unwrap();
    assert_eq!(frame.transient, ["timezone", "var-x.y_z"]);
    refused("    transient: ['a b']\n", "menu.frame.transient");
    refused("    transient: ['']\n", "menu.frame.transient");
    refused("    transient: ['a=b']\n", "menu.frame.transient");
    refused("    transient: [a, b, c, d, e, f, g, h, i]\n", "at most 8");
}
