//! The platform's time zone for a module that shows times itself and asks
//! for it in its manifest (`settings: [timezone]`, Grafana's dashboards
//! and alert mail): Settings → Platform's zone, read from the core (`GET
//! /updater/v1/platform`) before each round and written as `QD_TIMEZONE`
//! in the module's `.env`, so a change of the platform's zone reaches the
//! module without a reinstall. The value goes between single quotes; one
//! that is not an IANA-shaped name is refused.

use std::path::Path;

/// The `.env` key it writes.
pub const KEY: &str = "QD_TIMEZONE";

/// The `.env` line for `timezone`.
pub fn env_line(timezone: &str) -> Result<(String, String), String> {
    let shaped = !timezone.is_empty()
        && timezone.len() <= 64
        && timezone
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c));
    if !shaped {
        return Err(format!(
            "the time zone {timezone:?} is not a zone's name: not written"
        ));
    }
    Ok((KEY.to_string(), timezone.to_string()))
}

/// `env` with its `QD_TIMEZONE` line set to `timezone`; whether it changed.
pub fn write_env(env: &Path, timezone: &str) -> Result<bool, String> {
    let line = env_line(timezone)?;
    crate::module_mail::write_env_keys(env, &format!("{KEY}="), &[line])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_is_written_once_and_replaced_when_it_changes() {
        let dir = std::env::temp_dir().join(format!("agent-timezone-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let env = dir.join(".env");
        std::fs::write(
            &env,
            "IMAGE_GRAFANA=g\nQD_TIMEZONE='UTC'\nQD_TIMEZONE_X=keep\n",
        )
        .unwrap();
        assert!(write_env(&env, "America/Bogota").unwrap());
        let text = std::fs::read_to_string(&env).unwrap();
        assert_eq!(
            text,
            "IMAGE_GRAFANA=g\nQD_TIMEZONE_X=keep\nQD_TIMEZONE='America/Bogota'\n"
        );
        assert!(!write_env(&env, "America/Bogota").unwrap());
        // The mail's lines written after it leave it where it is, and
        // neither writer changes the file again.
        let mail = [("QD_MAIL_ENABLED".to_string(), "true".to_string())];
        assert!(crate::module_mail::write_env(&env, &mail).unwrap());
        assert!(!write_env(&env, "America/Bogota").unwrap());
        assert!(!crate::module_mail::write_env(&env, &mail).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_value_that_is_not_a_zone_is_refused() {
        for bad in ["", "UTC'; rm", "a b", "Europe/Paris\n"] {
            assert!(env_line(bad).is_err(), "{bad:?}");
        }
        assert!(env_line("Etc/GMT+5").is_ok());
    }
}
