//! `menu.frame.bar`: the app's own top bar, which carries the shell's
//! avatar (decision 0094 of the core). The modules are invented.

use module_manifest::{check_selector, Manifest, ManifestError};

fn manifest(bar: &str) -> Result<Manifest, ManifestError> {
    Manifest::parse(&format!(
        "name: board\nversion: 1.0.0\nroute: {{ path: /board, service: web, port: 3000 }}\n\
         menu:\n  label: {{ en: Board, es: Tablero }}\n  frame:\n    bar: {bar}\n"
    ))
}

fn refused(bar: &str, why: &str) {
    match manifest(bar) {
        Err(ManifestError::Invalid(w)) => assert!(w.contains(why), "{bar}: {w}"),
        other => panic!("{bar}: expected Invalid, got {other:?}"),
    }
}

/// `selector` alone must be refused, saying `why`.
fn bad(selector: &str, why: &str) {
    match check_selector("s", selector) {
        Err(ManifestError::Invalid(w)) => assert!(w.contains(why), "{selector}: {w}"),
        other => panic!("{selector}: expected Invalid, got {other:?}"),
    }
}

fn good(selector: &str) {
    assert_eq!(check_selector("s", selector), Ok(()), "{selector}");
}

#[test]
fn a_module_declares_its_bar() {
    let m = manifest(
        "{ selector: header, hide: ['header button:has(img[alt=\"User avatar\"])'], room: 10 }",
    )
    .unwrap();
    assert!(m.unknown_keys.is_empty(), "{:?}", m.unknown_keys);
    let bar = m.menu.unwrap().frame.unwrap().bar.unwrap();
    assert_eq!(bar.selector, "header");
    assert_eq!(bar.hide, ["header button:has(img[alt=\"User avatar\"])"]);
    assert_eq!(bar.room, Some(10));
}

#[test]
fn hide_and_room_are_optional() {
    let bar = manifest("{ selector: header.topbar }")
        .unwrap()
        .menu
        .unwrap()
        .frame
        .unwrap()
        .bar
        .unwrap();
    assert!(bar.hide.is_empty());
    assert_eq!(bar.room, None);
    match manifest("{ hide: [a] }") {
        Err(ManifestError::Malformed(_)) => {}
        other => panic!("expected Malformed, got {other:?}"),
    }
}

#[test]
fn hide_takes_up_to_eight_valid_selectors() {
    let eight = ["a"; 8].join(", ");
    assert!(manifest(&format!("{{ selector: header, hide: [{eight}] }}")).is_ok());
    refused(
        &format!("{{ selector: header, hide: [{eight}, a] }}"),
        "at most 8",
    );
    refused(
        "{ selector: header, hide: [a, 'b;c'] }",
        "menu.frame.bar.hide[1]",
    );
}

#[test]
fn room_is_one_to_sixteen_rem() {
    assert!(manifest("{ selector: header, room: 1 }").is_ok());
    assert!(manifest("{ selector: header, room: 16 }").is_ok());
    refused("{ selector: header, room: 0 }", "1 to 16 rem");
    refused("{ selector: header, room: 17 }", "1 to 16 rem");
    assert!(matches!(
        manifest("{ selector: header, room: 300 }"),
        Err(ManifestError::Malformed(_))
    ));
}

#[test]
fn an_invalid_selector_makes_the_manifest_invalid() {
    refused(
        "{ selector: 'header{color:red}' }",
        "menu.frame.bar.selector",
    );
}

#[test]
fn the_modules_selectors_are_accepted() {
    for selector in [
        "header",
        "header button:has(img[alt=\"User avatar\"])",
        "#main-menu",
        "#main-menu li:has([data-test=\"format-painter\"])",
        "#main-menu li:has(.f16)",
        "header:not(.page-header)",
        "header:not(.page-header) > :last-child",
        "header.header",
        "header.topbar",
        "nav ~ div + p * a[href^=\"x\"][href$=\"y\"][lang|=\"en\"]",
        "li:nth-child(2n+1):first-child:last-of-type:first-of-type",
        "a:is(.x):where(.y):nth-of-type(odd)",
        "[title=\"a ] ( b\"]",
    ] {
        good(selector);
    }
}

#[test]
fn a_selector_has_one_to_two_hundred_characters() {
    bad("", "1 to 200");
    bad("   ", "not blank");
    good(&"a".repeat(200));
    bad(&"a".repeat(201), "1 to 200");
}

#[test]
fn characters_outside_the_subset_are_refused() {
    for selector in [
        "a{", "a}", "a;", "@import", "a\\b", "a/b", "a<b", "a!", "a,b", "a[x='y']", "a%", "a\tb",
        "a\nb", "a\u{7f}", "á", "a&b", "a`",
    ] {
        bad(selector, "is not allowed");
    }
}

#[test]
fn url_is_refused() {
    bad("a:has(url(x))", "url(");
    bad("[x=\"URL(y)\"]", "url(");
}

#[test]
fn brackets_parentheses_and_quotes_are_balanced() {
    bad("a[x", "unbalanced [ ]");
    bad("a]", "unbalanced [ ]");
    bad("a:not(b", "unbalanced ( )");
    bad("a:not(b))", "unbalanced ( )");
    bad("a:not([b)]", "unbalanced");
    bad("a[x=\"y]", "unclosed quote");
}

#[test]
fn quotes_go_inside_brackets_only() {
    bad("a \"b\"", "only inside [...]");
    bad("a:not(\"b\")", "only inside [...]");
    good("a:not([b=\"c\"])");
}

#[test]
fn only_the_listed_pseudo_classes_are_allowed() {
    for selector in [
        "a:hover",
        "a:first-childish",
        "a:nth-last-child(2)",
        "a:NOT(b)",
        "a:not",
        "a:",
        "a[x=\"b:c\"]",
    ] {
        bad(selector, "only the pseudo-classes");
    }
    bad("a::before", "::");
    bad("a::after", "::");
}
