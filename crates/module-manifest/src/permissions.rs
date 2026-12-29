//! A module's own actions and managed policies, and the actions it names
//! (decision 0009): `menu.requires`, a role claim's values, a policy's
//! actions.
//!
//! ```yaml
//! menu:
//!   label: { en: Analytics, es: Análisis }
//!   requires: bi-superset:Author     # hides the entry without it
//! permissions:
//!   actions:
//!     - name: bi-superset:Author
//!       description: { en: Create charts, es: Crear gráficos }
//!   policies:
//!     - name: bi-superset:Authors
//!       description: { en: BI authors, es: Autores de BI }
//!       actions: [bi-superset:Author]
//! ```
//!
//! Module actions act on the installation as a whole (resource `*`). The
//! model checks the form `<prefix>:<Verb>` and the module's own prefix; the
//! core checks the rest (an action of its catalog).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::route::InLanguages;
use crate::ManifestError;

/// The longest description of an action or a policy.
const MAX_DESCRIPTION: usize = 200;

/// The module's own actions and managed policies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Permissions {
    #[serde(default)]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub policies: Vec<Policy>,
    /// The words its descriptions name as `{{word}}` / `{{Word}}`, with
    /// their defaults (quality decision 0112). Needs a core with the
    /// feature `module-labels`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<crate::labels::Labels>,
}

impl Permissions {
    /// Its texts with the default words put in and no words left: for a
    /// core that does not take them (quality decision 0112).
    pub fn with_default_words(mut self) -> Self {
        let Some(labels) = self.labels.take() else {
            return self;
        };
        let both = |d: &mut InLanguages| {
            d.en = crate::labels::render(&d.en, &labels.en);
            d.es = crate::labels::render(&d.es, &labels.es);
        };
        self.actions
            .iter_mut()
            .for_each(|a| both(&mut a.description));
        self.policies
            .iter_mut()
            .for_each(|p| both(&mut p.description));
        self
    }
}

/// An action, `<module>:<Verb>`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Action {
    pub name: String,
    pub description: InLanguages,
    /// The kind of resource it acts on (`source`: its resources are
    /// `source/<name>`, core decision 0107); none, the installation as a
    /// whole. Needs a core that takes it (1.4.0 on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    /// The names it had before (renamed): a core that takes them rewrites
    /// its custom policies naming one, so they keep allowing what they did.
    /// Each with the module's prefix, not a name declared now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formerly: Vec<String>,
}

/// A resource kind: a lower-case letter, then lower-case letters, digits
/// and `-`, at most 32.
fn resource_kind(kind: &str) -> bool {
    kind.len() <= 32
        && kind.starts_with(|c: char| c.is_ascii_lowercase())
        && kind
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A managed policy, `<module>:<Name>`, and the actions it allows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Policy {
    pub name: String,
    pub description: InLanguages,
    pub actions: Vec<String>,
    /// The names it had before (renamed): a core that takes them moves
    /// whatever was attached to one onto this policy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formerly: Vec<String>,
}

fn invalid(why: String) -> ManifestError {
    ManifestError::Invalid(why)
}

/// `<prefix>:<Verb>`: the prefix as a module's name, the verb a capital
/// then letters and digits; the prefix.
fn prefix(action: &str) -> Option<&str> {
    let (prefix, verb) = action.split_once(':')?;
    let prefix_ok = !prefix.is_empty()
        && prefix.len() <= 63
        && prefix
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    let verb_ok = verb.len() <= 64
        && verb.starts_with(|c: char| c.is_ascii_uppercase())
        && verb.chars().all(|c| c.is_ascii_alphanumeric());
    (prefix_ok && verb_ok).then_some(prefix)
}

/// The actions a module declares, to check those it names.
#[derive(Debug)]
pub(crate) struct Declared<'a> {
    module: &'a str,
    actions: BTreeSet<&'a str>,
}

impl Declared<'_> {
    /// An action the module names: of the core's catalog (its form only)
    /// or, with the module's prefix, one it declares.
    pub(crate) fn check(&self, what: &str, action: &str) -> Result<(), ManifestError> {
        let Some(prefix) = prefix(action) else {
            return Err(invalid(format!(
                "{what}: {action:?} is not an action (<prefix>:<Verb>)"
            )));
        };
        if prefix == self.module && !self.actions.contains(action) {
            return Err(invalid(format!(
                "{what}: {action:?} is not in permissions.actions"
            )));
        }
        Ok(())
    }
}

/// `permissions`: every action and policy with the module's prefix, once,
/// described in each language; a policy allows one action at least.
pub(crate) fn validate<'a>(
    module: &'a str,
    permissions: Option<&'a Permissions>,
) -> Result<Declared<'a>, ManifestError> {
    let mut declared = Declared {
        module,
        actions: BTreeSet::new(),
    };
    let Some(p) = permissions else {
        return Ok(declared);
    };
    if let Some(labels) = &p.labels {
        crate::labels::validate(labels)?;
    }
    let words = |name: &str, d: &InLanguages| {
        [&d.en, &d.es]
            .iter()
            .try_for_each(|t| crate::labels::check_placeholders(name, t, p.labels.as_ref()))
    };
    for a in &p.actions {
        check_own(module, "permissions.actions", &a.name, &a.description)?;
        words(&a.name, &a.description)?;
        if a.resource.as_deref().is_some_and(|k| !resource_kind(k)) {
            return Err(invalid(format!(
                "permissions.actions: {:?}: its resource is lower-case letters, digits and -, at most 32",
                a.name
            )));
        }
        if !declared.actions.insert(a.name.as_str()) {
            return Err(invalid(format!(
                "permissions.actions: {:?} appears twice",
                a.name
            )));
        }
    }
    let mut policies = BTreeSet::new();
    for policy in &p.policies {
        check_own(
            module,
            "permissions.policies",
            &policy.name,
            &policy.description,
        )?;
        words(&policy.name, &policy.description)?;
        if !policies.insert(policy.name.as_str()) {
            return Err(invalid(format!(
                "permissions.policies: {:?} appears twice",
                policy.name
            )));
        }
        if policy.actions.is_empty() {
            return Err(invalid(format!("{}: no action", policy.name)));
        }
        for a in &policy.actions {
            declared.check(&policy.name, a)?;
        }
    }
    let actions_before = p.actions.iter().map(|a| (a.name.as_str(), &a.formerly));
    formerly(
        module,
        "permissions.actions",
        &declared.actions,
        actions_before,
    )?;
    let policies_before = p.policies.iter().map(|p| (p.name.as_str(), &p.formerly));
    formerly(module, "permissions.policies", &policies, policies_before)?;
    Ok(declared)
}

/// `formerly`: each earlier name with the module's prefix, not a name
/// declared now, given once across the actions (or the policies).
fn formerly<'a>(
    module: &str,
    what: &str,
    now: &BTreeSet<&str>,
    entries: impl Iterator<Item = (&'a str, &'a Vec<String>)>,
) -> Result<(), ManifestError> {
    let mut seen = BTreeSet::new();
    for (name, before) in entries {
        for old in before {
            if prefix(old) != Some(module) {
                return Err(invalid(format!(
                    "{what}: {name:?}: formerly {old:?} is not <module>:<Name> with the module's name"
                )));
            }
            if now.contains(old.as_str()) {
                return Err(invalid(format!(
                    "{what}: {name:?}: formerly {old:?} is a name declared now"
                )));
            }
            if !seen.insert(old.as_str()) {
                return Err(invalid(format!("{what}: formerly {old:?} appears twice")));
            }
        }
    }
    Ok(())
}

/// A name with the module's prefix and its description.
fn check_own(
    module: &str,
    what: &str,
    name: &str,
    description: &InLanguages,
) -> Result<(), ManifestError> {
    match prefix(name) {
        Some(p) if p == module => {}
        Some(_) => {
            return Err(invalid(format!(
                "{what}: {name:?} does not have the module's name as prefix"
            )))
        }
        None => return Err(invalid(format!("{what}: {name:?} is not <module>:<Name>"))),
    }
    for text in [&description.en, &description.es] {
        let t = text.trim();
        if t.is_empty() || t.chars().count() > MAX_DESCRIPTION || t.chars().any(char::is_control) {
            return Err(invalid(format!(
                "{name}: description {text:?}: 1 to {MAX_DESCRIPTION} printable characters"
            )));
        }
    }
    Ok(())
}
