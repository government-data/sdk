//! `catalog/dimensions.yaml` (quality decision 0111): the entity's
//! overrides of the map form's defaults, per quality dimension and class
//! of column. Checked here by shape, so `qsdk config pack` and the
//! entity's CI refuse a wrong file before it reaches an installation; the
//! quality module checks it again, over its own defaults, when the release
//! is imported.
//!
//! The names below mirror quality's (`quality-dimensions`,
//! `quality-columns`, the rule language): when quality adds a class, a
//! check or a dimension, the same name is added here.

use std::collections::BTreeMap;

use serde::Deserialize;

/// The file's path in a release.
pub const PATH: &str = "catalog/dimensions.yaml";

/// The dimensions, in English as the rules write them and in Spanish.
const DIMENSIONS: &[(&str, &str)] = &[
    ("completeness", "completitud"),
    ("validity", "validez"),
    ("uniqueness", "unicidad"),
    ("accuracy", "exactitud"),
    ("consistency", "consistencia"),
    ("timeliness", "oportunidad"),
];
/// What an entry applies to: a class of column, or the dataset's key.
const TARGETS: &[&str] = &[
    "key",
    "document",
    "document_type",
    "name",
    "email",
    "mobile",
    "birth_date",
    "updated",
    "date",
    "amount",
    "grouping_code",
    "owner_code",
    "segment",
    "flag",
    "free_text",
    "other",
];
/// The checks the form proposes.
const CHECKS: &[&str] = &["required", "format", "range", "unique"];
const SEVERITIES: &[&str] = &["blocking", "major", "minor", "bloqueante", "mayor", "menor"];
const KINDS: &[&str] = &["document", "name", "phone", "email", "date", "financial"];
const PATTERNS: &[&str] = &["email", "mobile", "document", "date", "number", "flag"];
const NAMED: &[&str] = &[
    "email",
    "mobile_co",
    "divipola",
    "address_co",
    "person_name",
    "not_only_symbols",
    "capitalized",
    "normalized_spaces",
];
const CONDITIONS: &[&str] = &["negatives"];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    measure: Option<bool>,
    kind: Option<String>,
    check: Option<String>,
    pattern: Option<String>,
    named: Option<String>,
    // `min: 0`, `max: ":cut"`: only whether they are given is checked here.
    min: Option<serde::de::IgnoredAny>,
    max: Option<serde::de::IgnoredAny>,
    severity: Option<String>,
    unless: Option<String>,
    alert: Option<String>,
    label: Option<String>,
    default_days: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    es: String,
    en: String,
}

/// The whole file: sections by name, `texts`.
type File = BTreeMap<String, Option<BTreeMap<String, Option<Node>>>>;

/// A section's entry or a text, read by shape.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Node {
    Text(Text),
    Entry(Entry),
}

/// Every reason `yaml` is not a valid `catalog/dimensions.yaml`, each
/// with its place (`validity.amount.check`). Empty: valid.
pub fn check(yaml: &str) -> Vec<String> {
    if yaml.trim().is_empty() {
        return Vec::new();
    }
    let file: File = match serde_saphyr::from_str(yaml) {
        Ok(f) => f,
        Err(e) => return vec![e.to_string().lines().next().unwrap_or_default().to_string()],
    };
    let mut out = Vec::new();
    for (section, entries) in &file {
        let entries = entries.iter().flatten();
        if section == "texts" {
            for (name, node) in entries {
                match node.as_ref() {
                    None => {}
                    Some(Node::Text(t)) if !t.es.trim().is_empty() && !t.en.trim().is_empty() => {}
                    _ => out.push(format!("texts.{name}: needs es and en")),
                }
            }
            continue;
        }
        let Some(&(dimension, _)) = DIMENSIONS
            .iter()
            .find(|(en, es)| section == en || section == es)
        else {
            out.push(format!("{section}: not a dimension nor texts"));
            continue;
        };
        for (target, node) in entries {
            let at = format!("{dimension}.{target}");
            if !TARGETS.contains(&target.as_str()) {
                out.push(format!("{at}: unknown target"));
            }
            match node.as_ref() {
                None => {}
                Some(Node::Entry(e)) => entry(&at, dimension, target, e, &mut out),
                Some(Node::Text(_)) => out.push(format!("{at}: an entry, not a text")),
            }
        }
    }
    out
}

fn one_of(out: &mut Vec<String>, at: &str, key: &str, value: Option<&String>, allowed: &[&str]) {
    if let Some(v) = value {
        if !allowed.contains(&v.as_str()) {
            out.push(format!(
                "{at}.{key}: `{v}` is not one of {}",
                allowed.join(", ")
            ));
        }
    }
}

fn entry(at: &str, dimension: &str, target: &str, e: &Entry, out: &mut Vec<String>) {
    one_of(out, at, "kind", e.kind.as_ref(), KINDS);
    one_of(out, at, "check", e.check.as_ref(), CHECKS);
    one_of(out, at, "severity", e.severity.as_ref(), SEVERITIES);
    one_of(out, at, "pattern", e.pattern.as_ref(), PATTERNS);
    one_of(out, at, "named", e.named.as_ref(), NAMED);
    one_of(out, at, "unless", e.unless.as_ref(), CONDITIONS);
    if dimension == "consistency" {
        out.push(format!("{at}: consistency is never proposed"));
    }
    let measure = e.measure.unwrap_or(true);
    if dimension == "validity" && measure && e.kind.is_none() {
        out.push(format!("{at}.kind: a validity measure needs its kind"));
    }
    if dimension == "validity" && measure && e.kind.as_deref() == Some("date") && e.min.is_none() {
        out.push(format!(
            "{at}.min: a date's validity needs its first valid date"
        ));
    }
    if dimension != "validity" && e.kind.is_some() {
        out.push(format!("{at}.kind: only a validity entry has a kind"));
    }
    if e.default_days.is_some() && (dimension, target) != ("timeliness", "updated") {
        out.push(format!("{at}.default_days: only timeliness.updated"));
    }
    match e.check.as_deref() {
        None => {
            if e.severity.is_some() || e.alert.is_some() || e.label.is_some() {
                out.push(format!("{at}: severity, alert and label go with a check"));
            }
            if !measure {
                out.push(format!("{at}: proposes nothing"));
            }
        }
        Some(check) => {
            if e.severity.is_none() {
                out.push(format!("{at}.severity: a check needs its severity"));
            }
            if check == "format" && e.pattern.is_some() == e.named.is_some() {
                out.push(format!(
                    "{at}.check: a format needs one of pattern or named"
                ));
            }
            if check == "range" && e.min.is_none() && e.max.is_none() {
                out.push(format!("{at}.check: a range needs min, max or both"));
            }
            for (key, name) in [("alert", &e.alert), ("label", &e.label)] {
                if name.is_none() {
                    out.push(format!("{at}.{key}: a check needs its {key}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn a_good_file_passes_in_either_language() {
        let yaml = concat!(
            "validez:\n",
            "  document: { kind: document, check: format, pattern: document, severity: mayor, alert: bad_format, label: format_document }\n",
            "  amount: ~\n",
            "completeness:\n",
            "  key: { check: required, severity: blocking, alert: empty, label: not_empty }\n",
            "texts:\n",
            "  empty: { es: \"Sin dato\", en: \"No value\" }\n",
        );
        assert_eq!(check(yaml), Vec::<String>::new());
        assert!(check("").is_empty());
    }

    #[test]
    fn wrong_entries_are_named_with_their_place() {
        let all = check(concat!(
            "validity:\n",
            "  telefono: { kind: phone }\n",
            "  date: { kind: date, max: \":cut\" }\n",
            "  email: { kind: mail, check: fresh, severity: grave, alert: a, label: b }\n",
            "  amount: { check: range, severity: major, alert: a, label: b }\n",
            "quality:\n",
            "  amount: {}\n",
            "consistency:\n",
            "  amount: {}\n",
            "texts:\n",
            "  a: { es: \"\", en: x }\n",
        ));
        for expected in [
            "validity.telefono: unknown target",
            "validity.email.kind: `mail`",
            "validity.email.check: `fresh`",
            "validity.email.severity: `grave`",
            "validity.amount.kind: a validity measure needs its kind",
            "validity.amount.check: a range needs min, max or both",
            "validity.date.min: a date's validity needs its first valid date",
            "quality: not a dimension",
            "consistency.amount: consistency is never proposed",
            "texts.a: needs es and en",
        ] {
            assert!(
                all.iter().any(|f| f.starts_with(expected)),
                "{expected}\n{all:#?}"
            );
        }
    }

    #[test]
    fn an_unknown_key_is_refused() {
        assert!(!check("validity:\n  email: { kind: email, colour: red }\n").is_empty());
    }
}
