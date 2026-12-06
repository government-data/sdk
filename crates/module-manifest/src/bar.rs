//! The app's own top bar, which carries the shell's avatar (decision 0094
//! of the core, amendment of 2026-12-01 (2)): `menu.frame.bar`.
//!
//! ```yaml
//! menu:
//!   frame:
//!     bar:
//!       selector: header                                  # one CSS selector
//!       hide: ['header button:has(img[alt="User avatar"])']  # up to 8
//!       room: 10                                          # rem, 1 to 16
//! ```
//!
//! The shell builds its CSS from these parts alone, so a selector is held
//! to a small, safe subset of CSS ([`check_selector`]).

use serde::{Deserialize, Serialize};

use crate::ManifestError;

/// The most `hide` selectors.
pub const MAX_BAR_HIDE: usize = 8;
/// The longest selector, in characters.
pub const MAX_SELECTOR: usize = 200;
/// The `room` range, in rem.
pub const BAR_ROOM: std::ops::RangeInclusive<u8> = 1..=16;

/// The pseudo-classes a selector may use; every `:` starts one of them.
const PSEUDO_CLASSES: &[&str] = &[
    ":not(",
    ":has(",
    ":is(",
    ":where(",
    ":first-child",
    ":last-child",
    ":nth-child(",
    ":nth-of-type(",
    ":first-of-type",
    ":last-of-type",
];

/// The app's own top bar.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Bar {
    /// The bar: one CSS selector.
    pub selector: String,
    /// The app's controls the shell hides (`display: none`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hide: Vec<String>,
    /// The room left at the bar's end for the avatar, in rem.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<u8>,
}

fn invalid(why: String) -> ManifestError {
    ManifestError::Invalid(why)
}

/// `menu.frame.bar`'s rules.
pub(crate) fn validate(bar: &Bar) -> Result<(), ManifestError> {
    let at = "menu.frame.bar";
    check_selector(&format!("{at}.selector"), &bar.selector)?;
    if bar.hide.len() > MAX_BAR_HIDE {
        return Err(invalid(format!(
            "{at}.hide: at most {MAX_BAR_HIDE} selectors"
        )));
    }
    for (i, selector) in bar.hide.iter().enumerate() {
        check_selector(&format!("{at}.hide[{i}]"), selector)?;
    }
    if let Some(room) = bar.room {
        if !BAR_ROOM.contains(&room) {
            return Err(invalid(format!(
                "{at}.room {room}: {} to {} rem",
                BAR_ROOM.start(),
                BAR_ROOM.end()
            )));
        }
    }
    Ok(())
}

/// One CSS selector of the subset the shell accepts: 1 to
/// [`MAX_SELECTOR`] characters of `[A-Za-z0-9 _#.>+~*()[]="^$|-]` and `:`,
/// not blank, no `url(`; `[]` and `()` balanced and `"` paired, a quoted
/// value only inside `[...]` (brackets in it are literal); every `:` starts
/// one of [`PSEUDO_CLASSES`] (so no `::`).
pub fn check_selector(at: &str, selector: &str) -> Result<(), ManifestError> {
    let refuse = |why: &str| Err(invalid(format!("{at} {selector:?}: {why}")));
    let len = selector.chars().count();
    if len == 0 || len > MAX_SELECTOR || selector.trim().is_empty() {
        return refuse(&format!("1 to {MAX_SELECTOR} characters, not blank"));
    }
    if let Some(c) = selector.chars().find(|&c| !is_selector_char(c)) {
        return refuse(&format!(
            "{c:?} is not allowed (only letters, digits, space and _#.>+~*()[]=\"^$|-:)"
        ));
    }
    if selector.to_ascii_lowercase().contains("url(") {
        return refuse("url( is not allowed");
    }
    if selector.contains("::") {
        return refuse("pseudo-elements (::) are not allowed");
    }
    for (i, _) in selector.match_indices(':') {
        if !PSEUDO_CLASSES
            .iter()
            .any(|p| starts_pseudo(&selector[i..], p))
        {
            return refuse(&format!(
                "only the pseudo-classes {} are allowed",
                PSEUDO_CLASSES.join(" ")
            ));
        }
    }
    if let Err(why) = check_nesting(selector) {
        return refuse(why);
    }
    Ok(())
}

fn is_selector_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || " _#.>+~*()[]=\"^$|-:".contains(c)
}

/// `rest` starts with `pseudo`, and a name without `(` ends there
/// (`:first-child`, not `:first-childish`).
fn starts_pseudo(rest: &str, pseudo: &str) -> bool {
    let Some(after) = rest.strip_prefix(pseudo) else {
        return false;
    };
    pseudo.ends_with('(')
        || !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Balanced `[]` and `()`, paired `"` and quotes inside `[...]` only.
fn check_nesting(selector: &str) -> Result<(), &'static str> {
    let mut open = Vec::new();
    let mut quoted = false;
    for c in selector.chars() {
        match (quoted, c) {
            (true, '"') => quoted = false,
            (true, _) => {}
            (false, '"') if open.last() == Some(&'[') => quoted = true,
            (false, '"') => return Err("a quoted value only inside [...]"),
            (false, '[' | '(') => open.push(c),
            (false, ']') if open.pop() != Some('[') => return Err("unbalanced [ ]"),
            (false, ')') if open.pop() != Some('(') => return Err("unbalanced ( )"),
            _ => {}
        }
    }
    if quoted {
        return Err("an unclosed quote");
    }
    match open.last() {
        Some('[') => Err("unbalanced [ ]"),
        Some(_) => Err("unbalanced ( )"),
        None => Ok(()),
    }
}
