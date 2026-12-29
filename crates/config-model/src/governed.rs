//! `catalog/governed.yaml` (quality decision 0111): what the entity's own
//! scripts write, shown read-only in the platform and never exported back.
//!
//! ```yaml
//! roles:
//!   names: [dimension, drift, document_number]
//!   datasets: all                 # or a list of datasets
//!   by: key-fields.yaml
//! measures:
//!   datasets: [clientes_naturales]
//!   by: sfc-matrix.yaml
//! ```
//!
//! Checked by shape and against the release's datasets; the quality module
//! honours it.

use serde::Deserialize;

/// The file's path in a release.
pub const PATH: &str = "catalog/governed.yaml";

/// The roles a mapping's field may hold (quality's `FieldRole`).
const ROLES: &[&str] = &[
    "entity",
    "dimension",
    "segment",
    "updated",
    "outlier_amount",
    "drift",
    "active",
    "owner",
    "owner_group",
    "owner_email",
    "document_type",
    "document_number",
    "display_name",
];

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Datasets {
    All(String),
    Some(Vec<String>),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Roles {
    names: Vec<String>,
    datasets: Datasets,
    by: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Measures {
    datasets: Datasets,
    by: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    roles: Option<Roles>,
    measures: Option<Measures>,
}

/// Every reason `yaml` is not a valid `catalog/governed.yaml` for a
/// release of `datasets`. Empty: valid.
pub fn check(yaml: &str, datasets: &[String]) -> Vec<String> {
    let file: File = match serde_saphyr::from_str(yaml) {
        Ok(f) => f,
        Err(e) => return vec![e.to_string().lines().next().unwrap_or_default().to_string()],
    };
    let mut out = Vec::new();
    let mut named = |section: &str, d: &Datasets, by: &str| {
        match d {
            Datasets::All(all) if all == "all" => {}
            Datasets::All(other) => {
                out.push(format!("{section}.datasets: `{other}`: all or a list"))
            }
            Datasets::Some(list) => {
                for name in list.iter().filter(|n| !datasets.contains(n)) {
                    out.push(format!(
                        "{section}.datasets: no dataset `{name}` in the release"
                    ));
                }
            }
        }
        if by.trim().is_empty() {
            out.push(format!("{section}.by: names the file that writes it"));
        }
    };
    if let Some(r) = &file.roles {
        named("roles", &r.datasets, &r.by);
    }
    if let Some(m) = &file.measures {
        named("measures", &m.datasets, &m.by);
    }
    if let Some(r) = &file.roles {
        for name in r.names.iter().filter(|n| !ROLES.contains(&n.as_str())) {
            out.push(format!("roles.names: `{name}` is not a role"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn names_and_datasets_must_exist() {
        let ds = vec!["a".to_string()];
        let good = "roles:\n  names: [drift, dimension]\n  datasets: all\n  by: key-fields.yaml\nmeasures:\n  datasets: [a]\n  by: sfc-matrix.yaml\n";
        assert!(check(good, &ds).is_empty());
        let bad = "roles:\n  names: [drift, owl]\n  datasets: some\n  by: x\nmeasures:\n  datasets: [b]\n  by: \"\"\n";
        let all = check(bad, &ds);
        assert_eq!(all.len(), 4, "{all:#?}");
        assert!(!check("colour: red\n", &ds).is_empty());
    }
}
