//! The words a module's permissions' texts name, and the page some people
//! land on (quality decision 0112).
//!
//! ```yaml
//! menu:
//!   landing:                       # who holds only these lands on the page
//!     actions: [quality:ViewOwnRecords, quality:ViewAllOwners]
//!     path: { en: /bi/superset/dashboard/qd-owners-es/, es: /bi/superset/dashboard/qd-owners-es/ }
//! permissions:
//!   labels:                        # `{{owner}}`, `{{Owner}}` in descriptions
//!     en: { owner: owner, owners: owners }
//!     es: { owner: responsable, owners: responsables }
//! ```
//!
//! The installation may name its own words later (the module asks the
//! core, `PUT /v1/labels`); the defaults here stand until it does.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::route::InLanguages;
use crate::ManifestError;

/// The most words a module declares.
pub const MAX_LABELS: usize = 12;
/// The longest word.
pub const MAX_WORD: usize = 40;
/// The most actions a landing names.
pub const MAX_LANDING_ACTIONS: usize = 32;

/// Words by name in each language.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Labels {
    pub en: BTreeMap<String, String>,
    pub es: BTreeMap<String, String>,
}

/// The page whoever holds only `actions` lands on, under the route.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Landing {
    pub actions: Vec<String>,
    pub path: InLanguages,
}

fn invalid(why: String) -> ManifestError {
    ManifestError::Invalid(why)
}

fn is_name(name: &str) -> bool {
    (1..=20).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
}

fn is_word(word: &str) -> bool {
    let w = word.trim();
    !w.is_empty()
        && w.chars().count() <= MAX_WORD
        && !w
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | '{' | '}' | '&' | '"' | '`'))
}

/// The same words in both languages, named in lower case, each a word.
pub(crate) fn validate(labels: &Labels) -> Result<(), ManifestError> {
    if labels.en.keys().ne(labels.es.keys()) {
        return Err(invalid(
            "permissions.labels: the same words in en and es".into(),
        ));
    }
    if labels.en.len() > MAX_LABELS {
        return Err(invalid(format!(
            "permissions.labels: at most {MAX_LABELS} words"
        )));
    }
    for (name, word) in labels.en.iter().chain(&labels.es) {
        if !is_name(name) {
            return Err(invalid(format!(
                "permissions.labels: {name:?} is lower-case letters and _"
            )));
        }
        if !is_word(word) {
            return Err(invalid(format!(
                "permissions.labels.{name}: {word:?}, 1 to {MAX_WORD} characters without markup"
            )));
        }
    }
    Ok(())
}

/// Each `{{word}}` (or `{{Word}}`) of `text` names a word of `labels`.
pub(crate) fn check_placeholders(
    what: &str,
    text: &str,
    labels: Option<&Labels>,
) -> Result<(), ManifestError> {
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(invalid(format!("{what}: an unclosed {{{{")));
        };
        let name = &after[..end];
        let lower = name
            .chars()
            .next()
            .map(|c| c.to_ascii_lowercase().to_string() + &name[c.len_utf8()..])
            .unwrap_or_default();
        if !labels.is_some_and(|l| l.en.contains_key(&lower)) {
            return Err(invalid(format!(
                "{what}: {{{{{name}}}}} is not in permissions.labels"
            )));
        }
        rest = &after[end + 2..];
    }
    Ok(())
}

/// `text` with each `{{word}}` of `words` put in, `{{Word}}` capitalised.
pub(crate) fn render(text: &str, words: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            break;
        };
        let name = &after[..end];
        let mut chars = name.chars();
        let first = chars.next().unwrap_or(' ');
        let lower = first.to_ascii_lowercase().to_string() + chars.as_str();
        match words.get(&lower) {
            Some(w) if first.is_ascii_uppercase() => {
                let mut c = w.trim().chars();
                out.extend(c.next().into_iter().flat_map(char::to_uppercase));
                out.push_str(c.as_str());
            }
            Some(w) => out.push_str(w.trim()),
            None => out.push_str(&rest[start..start + 4 + end]),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// A landing: one action at least, at most [`MAX_LANDING_ACTIONS`], each
/// an action; its page under the route.
pub(crate) fn validate_landing(landing: &Landing, route: &str) -> Result<(), ManifestError> {
    if landing.actions.is_empty() || landing.actions.len() > MAX_LANDING_ACTIONS {
        return Err(invalid(format!(
            "menu.landing.actions: 1 to {MAX_LANDING_ACTIONS} actions"
        )));
    }
    for path in [&landing.path.en, &landing.path.es] {
        if !crate::route::under(path, route) {
            return Err(invalid(format!(
                "menu.landing.path {path:?} is not under the route {route:?}"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(en: &[(&str, &str)], es: &[(&str, &str)]) -> Labels {
        let m = |p: &[(&str, &str)]| {
            p.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect()
        };
        Labels {
            en: m(en),
            es: m(es),
        }
    }

    #[test]
    fn words_are_the_same_in_both_languages_and_read_as_words() {
        let ok = labels(&[("owner", "owner")], &[("owner", "responsable")]);
        assert!(validate(&ok).is_ok());
        assert!(validate(&labels(&[("owner", "owner")], &[])).is_err());
        assert!(validate(&labels(&[("Owner", "x")], &[("Owner", "x")])).is_err());
        assert!(validate(&labels(&[("owner", "<b>")], &[("owner", "x")])).is_err());
    }

    #[test]
    fn a_placeholder_names_a_declared_word_in_any_case() {
        let l = labels(&[("owner", "owner")], &[("owner", "responsable")]);
        assert!(check_placeholders("d", "View {{owner}}, {{Owner}}", Some(&l)).is_ok());
        assert!(check_placeholders("d", "No word", None).is_ok());
        assert!(check_placeholders("d", "View {{group}}", Some(&l)).is_err());
        assert!(check_placeholders("d", "View {{owner}}", None).is_err());
        assert!(check_placeholders("d", "View {{owner", Some(&l)).is_err());
    }

    #[test]
    fn the_defaults_go_in_for_a_core_without_words() {
        let l = labels(&[("owner", "owner")], &[("owner", "responsable")]);
        assert_eq!(render("{{Owner}} of {{owner}}", &l.en), "Owner of owner");
        assert_eq!(render("{{Owner}}: {{x}}", &l.es), "Responsable: {{x}}");
    }

    #[test]
    fn a_landing_names_actions_and_stays_under_the_route() {
        let landing = |actions: Vec<String>, p: &str| Landing {
            actions,
            path: InLanguages {
                en: p.into(),
                es: p.into(),
            },
        };
        let own = vec!["quality:ViewOwnRecords".to_string()];
        assert!(
            validate_landing(&landing(own.clone(), "/bi/superset/dashboard/x/"), "/bi").is_ok()
        );
        assert!(validate_landing(&landing(vec![], "/bi/"), "/bi").is_err());
        assert!(validate_landing(&landing(own, "/docs/"), "/bi").is_err());
    }
}
