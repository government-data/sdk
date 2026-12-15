//! What a module's route file names of the installation (decision 0002,
//! the amendment to steps 3, 7 and 9, point 2): the web's domain, the
//! machines' name and the certificate resolver, read from the core's
//! `.env`, which the installer wrote, and written into the file as they
//! are. The file does not ask Traefik's environment for them (`{{ env
//! "APP_DOMAIN" }}`): a variable missing from Traefik's container silently
//! became `localhost`, and no request for the real domain matched.
//!
//! The defaults are the core's compose's, so a file means what Traefik
//! would have read: `APP_DOMAIN` unset is `localhost`, `INTERNAL_DOMAIN`
//! unset is `internal.<APP_DOMAIN>`, and `QD_TLS_MODE` unset is `file`,
//! which has no certificate resolver (any other mode: `letsencrypt`).

use std::path::Path;

/// The installation's names, as a route file writes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    /// The web's domain: the Host of every module's web router.
    pub domain: String,
    /// The machines' name: the internal routers' Host and SNI suffix.
    pub internal: String,
    /// The web routers' certificate resolver; empty with `QD_TLS_MODE=file`.
    pub resolver: &'static str,
}

impl Site {
    /// From the core's `.env` at `env`.
    pub fn read(env: &Path) -> Result<Site, String> {
        let text = std::fs::read_to_string(env).map_err(|e| format!("{}: {e}", env.display()))?;
        Site::parse(&text).map_err(|e| format!("{}: {e}", env.display()))
    }

    /// From the text of the core's `.env`; a name that cannot be written
    /// into a route (other than letters, digits, `-` and `.`) is refused.
    pub fn parse(env: &str) -> Result<Site, String> {
        let domain = value(env, "APP_DOMAIN").unwrap_or_else(|| "localhost".to_string());
        let internal =
            value(env, "INTERNAL_DOMAIN").unwrap_or_else(|| format!("internal.{domain}"));
        for (key, name) in [("APP_DOMAIN", &domain), ("INTERNAL_DOMAIN", &internal)] {
            if !is_name(name) {
                return Err(format!("{key} {name:?} cannot be written in a route"));
            }
        }
        let resolver = match value(env, "QD_TLS_MODE").as_deref() {
            None | Some("file") => "",
            Some(_) => "letsencrypt",
        };
        Ok(Site {
            domain,
            internal,
            resolver,
        })
    }
}

/// The last non-empty value of `key` in `env`, unquoted.
fn value(env: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    env.lines()
        .filter_map(|l| l.trim().strip_prefix(prefix.as_str()))
        .map(|v| v.trim().trim_matches('"').trim_matches('\'').to_string())
        .rfind(|v| !v.is_empty())
}

/// A DNS name a route can carry between backquotes.
fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_core_s_names_and_resolver_come_from_its_env() {
        let site = Site::parse(
            "# comment\nAPP_DOMAIN=\nAPP_DOMAIN=qd.example.test\n\
             INTERNAL_DOMAIN=\"vm-1.example.test\"\nQD_TLS_MODE=acme\n",
        )
        .unwrap();
        assert_eq!(
            site,
            Site {
                domain: "qd.example.test".into(),
                internal: "vm-1.example.test".into(),
                resolver: "letsencrypt",
            }
        );
        assert_eq!(
            Site::parse("APP_DOMAIN=qd.example.test\nQD_TLS_MODE=file\n")
                .unwrap()
                .resolver,
            ""
        );
    }

    #[test]
    fn unset_values_are_the_core_s_compose_defaults() {
        let site = Site::parse("QD_MODULE_DIR=/opt/government-data/core\n").unwrap();
        assert_eq!(site.domain, "localhost");
        assert_eq!(site.internal, "internal.localhost");
        assert_eq!(site.resolver, "", "QD_TLS_MODE unset is file");
        let site = Site::parse("APP_DOMAIN=qd.example.test\n").unwrap();
        assert_eq!(site.internal, "internal.qd.example.test");
    }

    #[test]
    fn a_name_a_route_cannot_carry_is_refused() {
        for env in [
            "APP_DOMAIN=qd.example.test`) || Host(`x\n",
            "APP_DOMAIN=qd.example.test\nINTERNAL_DOMAIN={{ env \"X\" }}\n",
        ] {
            let err = Site::parse(env).unwrap_err();
            assert!(err.contains("cannot be written in a route"), "{err}");
        }
        let err = Site::read(Path::new("/nonexistent/core/.env")).unwrap_err();
        assert!(err.contains("core/.env"), "{err}");
    }
}
