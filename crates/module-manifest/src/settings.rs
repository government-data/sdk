//! The platform's settings a module asks the agent to keep in step (core
//! decision 0072, points 8 and 9, as amended on 2026-12-08):
//!
//! ```yaml
//! settings: [mail]
//! ```
//!
//! - `mail`: Settings → Mail's SMTP server, sender and alert mailboxes,
//!   for a module that sends mail itself (Grafana's alerts), read from the
//!   core (`GET /updater/v1/mail`) before each round and
//!   written as `QD_MAIL_*` in the module's `.env`, its password in
//!   `secrets/mail-password`; the module's running services are brought up
//!   again when it changed. An older agent ignores the key.
//! - `timezone`: the platform's time zone (Settings → Platform), for a
//!   module that shows times itself (Grafana's dashboards and alert
//!   mail), read from the core (`GET /updater/v1/platform`) before each
//!   round and written as `QD_TIMEZONE` in the module's `.env`; its
//!   running services are brought up again when it changed.

use crate::validate::{check_unique, invalid};
use crate::ManifestError;

/// Settings → Mail for a module that sends mail itself.
pub const MAIL: &str = "mail";

/// The platform's time zone for a module that shows times itself.
pub const TIMEZONE: &str = "timezone";

/// Every setting a module may ask for.
pub const SETTINGS: &[&str] = &[MAIL, TIMEZONE];

/// Each one of [`SETTINGS`], once.
pub(crate) fn validate(settings: &[String]) -> Result<(), ManifestError> {
    for s in settings {
        if !SETTINGS.contains(&s.as_str()) {
            return Err(invalid(format!(
                "settings: {s:?} is not one of {}",
                SETTINGS.join(", ")
            )));
        }
    }
    check_unique("settings", settings.iter().map(String::as_str))
}

#[cfg(test)]
mod tests {
    use crate::Manifest;

    const BASE: &str = "name: m\nversion: 1.0.0\n";

    #[test]
    fn a_module_asks_for_the_mail() {
        let m = Manifest::parse(&format!("{BASE}settings: [mail]\n")).unwrap();
        assert!(m.wants(super::MAIL));
        assert!(m.unknown_keys.is_empty());
        let none = Manifest::parse(BASE).unwrap();
        assert!(!none.wants(super::MAIL));
        let both = Manifest::parse(&format!("{BASE}settings: [mail, timezone]\n")).unwrap();
        assert!(both.wants(super::MAIL) && both.wants(super::TIMEZONE));
    }

    #[test]
    fn an_unknown_or_repeated_setting_is_refused() {
        for bad in ["[time-zone]", "[mail, mail]"] {
            let e = Manifest::parse(&format!("{BASE}settings: {bad}\n")).unwrap_err();
            assert!(e.to_string().contains("settings"), "{e}");
        }
    }
}
