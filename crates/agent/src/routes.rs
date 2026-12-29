//! The installed modules' Traefik routes (decision 0002, the amendment to
//! steps 3, 7 and 9, point 2): one file per module with a `route` in its
//! manifest, `module-<module>.yml`, in the folder the core's Traefik
//! watches ([`crate::paths::Paths::routes_dir`]). A file put in a subfolder
//! after Traefik started is not read, so the files go in that folder
//! itself; each is written aside (`.tmp`, which Traefik does not read) and
//! renamed. [`sync`] writes the installed modules' and removes the files of
//! the modules that are no longer installed or have no route.
//!
//! The router names two middlewares of the core's package:
//! `module-chain@file` always, then `module-forward-auth@file` for
//! `auth: forward`. The host, the machines' name and the certificate
//! resolver are written in as they are, from the core's `.env`
//! ([`crate::route_site`]): no `{{ env }}` of Traefik's environment.
//!
//! A module that declares a drain or a removal check, or provides a
//! capability, also gets a router on the `internal` entry point (ruling
//! 95): `Host(<INTERNAL_DOMAIN>) && PathPrefix(/modules/<module>/)`, with
//! the core's `machines` TLS options (a client certificate of the CA
//! required), the prefix stripped and the verified certificate passed
//! (`passTLSClientCert`) both as the PEM, in `X-Forwarded-Tls-Client-Cert`,
//! and as its subject (O, OU, CN) and serial number, in
//! `X-Forwarded-Tls-Client-Cert-Info`, to the same service as its route.
//! A module reads either; Traefik replaces both headers a client sends.

use std::path::Path;

use module_manifest::{Auth, InternalHost, Manifest, Route};

use crate::route_site::Site;

/// A module's route file's name.
pub fn file_name(module: &str) -> String {
    format!("module-{module}.yml")
}

/// Whether `m` is called by the core or by other machines on the internal
/// entry point: a drain, a removal check or a capability it provides.
pub fn called_inside(m: &Manifest) -> bool {
    m.drain.is_some() || m.removal.is_some() || !m.provides.capabilities.is_empty()
}

/// The route file of `module` serving `route` on `site`, with its internal
/// router when `inside`.
pub fn render(
    module: &str,
    route: &Route,
    auth: Option<Auth>,
    inside: bool,
    site: &Site,
) -> String {
    let name = format!("module-{module}");
    let path = &route.path;
    let middlewares = match auth {
        Some(Auth::Forward) => "[module-chain@file, module-forward-auth@file]",
        Some(Auth::Oidc) | None => "[module-chain@file]",
    };
    let server = format!("http://{module}-{}:{}", route.service, route.port);
    let (internal_router, internal_middlewares) = if inside {
        internal_parts(module, &name, &site.internal)
    } else {
        (String::new(), String::new())
    };
    let (domain, resolver) = (&site.domain, site.resolver);
    let s3 = s3_router(&name, route, site);
    format!(
        r#"# Written by government-data-agent from the module {module:?}'s manifest
# (module.yaml); rewritten after every start, removed with the module.
http:
  routers:
    {name}:
      rule: "Host(`{domain}`) && (Path(`{path}`) || PathPrefix(`{path}/`))"
      entryPoints: [websecure]
      tls:
        certResolver: "{resolver}"
      priority: 50
      service: {name}
      middlewares: {middlewares}
{s3}{internal_router}  services:
    {name}:
      loadBalancer:
        servers:
          - url: "{server}"
{internal_middlewares}"#
    )
}

/// The router of a route with `s3`: a request signed with SigV4 (header or
/// presigned URL), whatever its path, to the route's service, above the
/// module routes and the web's catch-all. No middleware: the rate limit,
/// headers and compression of `module-chain` are a browser page's, and S3
/// answers its signed requests itself. Empty without `s3`.
pub(crate) fn s3_router(name: &str, route: &Route, site: &Site) -> String {
    if !route.s3 {
        return String::new();
    }
    let (domain, resolver) = (&site.domain, site.resolver);
    format!(
        r#"    {name}-s3:
      rule: "Host(`{domain}`) && (HeaderRegexp(`Authorization`, `^AWS4-HMAC-SHA256 `) || QueryRegexp(`X-Amz-Algorithm`, `^AWS4-HMAC-SHA256$`))"
      entryPoints: [websecure]
      tls:
        certResolver: "{resolver}"
      priority: 100
      service: {name}
"#
    )
}

/// The internal router and its middlewares (ruling 95).
fn internal_parts(module: &str, name: &str, internal: &str) -> (String, String) {
    let router = format!(
        r#"    {name}-internal:
      rule: "Host(`{internal}`) && PathPrefix(`/modules/{module}/`)"
      entryPoints: [internal]
      tls:
        options: machines
      service: {name}
      middlewares: [{name}-internal-strip, {name}-internal-certificate]
"#
    );
    let middlewares = format!(
        r#"  middlewares:
    {name}-internal-strip:
      stripPrefix:
        prefixes: ["/modules/{module}"]
    {name}-internal-certificate:
      passTLSClientCert:
        pem: true
        info:
          serialNumber: true
          subject:
            organization: true
            organizationalUnit: true
            commonName: true
"#
    );
    (router, middlewares)
}

/// The TCP routers of a module's `internal_hosts` (decision 0019 point 6):
/// `HostSNI(<prefix>.<INTERNAL_DOMAIN>)` on `websecure`, passed through
/// as TLS to `<service>:<port>`, which terminates it; empty without hosts.
pub fn tcp_part(module: &str, hosts: &[InternalHost], site: &Site) -> String {
    if hosts.is_empty() {
        return String::new();
    }
    let mut routers = String::new();
    let mut services = String::new();
    for h in hosts {
        let name = format!("module-{module}-{}", h.prefix);
        routers.push_str(&format!(
            r#"    {name}:
      rule: "HostSNI(`{prefix}.{internal}`)"
      entryPoints: [websecure]
      tls:
        passthrough: true
      service: {name}
"#,
            prefix = h.prefix,
            internal = site.internal
        ));
        services.push_str(&format!(
            r#"    {name}:
      loadBalancer:
        servers:
          - address: "{module}-{service}:{port}"
"#,
            service = h.service,
            port = h.port
        ));
    }
    format!("tcp:\n  routers:\n{routers}  services:\n{services}")
}

/// The file of a module with internal hosts and no route.
fn tcp_only(module: &str, hosts: &[InternalHost], site: &Site) -> String {
    format!(
        "# Written by government-data-agent from the module {module:?}'s manifest\n\
         # (module.yaml); rewritten after every start, removed with the module.\n{}",
        tcp_part(module, hosts, site)
    )
}

/// The core's `internal.yml` (its routers on the internal entry point)
/// taken again from the core's package in use
/// (`<install>/core/current/infra/traefik/internal.yml`) when it differs
/// from the one Traefik reads in `dir`: install.sh writes it once, so a
/// release that changed it reached no installed master. Only replaced, set
/// aside and renamed (Traefik reads a whole file); never made here (it
/// waits for the internal certificate, install.sh's step). Whether it was.
pub fn core_internal(install: &Path, dir: &Path) -> Result<bool, String> {
    let src = install.join("core/current/infra/traefik/internal.yml");
    let dst = dir.join("internal.yml");
    let (Ok(want), Ok(have)) = (std::fs::read(&src), std::fs::read(&dst)) else {
        return Ok(false);
    };
    if want == have {
        return Ok(false);
    }
    let aside = dir.join(".internal.yml.new");
    std::fs::write(&aside, &want).map_err(|e| format!("{}: {e}", aside.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&aside, std::fs::Permissions::from_mode(0o644))
            .map_err(|e| format!("{}: {e}", aside.display()))?;
    }
    std::fs::rename(&aside, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    tracing::info!("the core's internal routes taken from its package in use");
    Ok(true)
}

/// Write the route of every module of `installed` whose manifest has one
/// into `dir`, on `site` (its error returned only when a file is to be
/// written), and remove every other module's route file there. A route
/// `via: gate` is [`crate::gate_routes`]'s: its file is kept as it is.
///
/// A module's internal router names the core's `machines` TLS options,
/// which `internal.yml` defines; until install.sh puts that file in `dir`
/// (once the internal certificate is issued) the routes are written
/// without it, so Traefik does not log "unknown TLS options" for each such
/// router at the install's first start. The provision step's sync, with
/// `internal.yml` there, adds them.
pub fn sync(
    dir: &Path,
    installed: &[(String, Option<Manifest>)],
    site: &Result<Site, String>,
) -> Result<(), String> {
    let site = || site.as_ref().map_err(Clone::clone);
    let tls_options = dir.join("internal.yml").exists();
    let mut keep = Vec::new();
    for (module, manifest) in installed {
        let Some(m) = manifest else { continue };
        let Some(route) = &m.route else {
            if !m.internal_hosts.is_empty() {
                write(dir, module, &tcp_only(module, &m.internal_hosts, site()?))?;
                keep.push(file_name(module));
            }
            continue;
        };
        if route.via_gate() {
            keep.push(file_name(module));
            continue;
        }
        let site = site()?;
        let text = render(module, route, m.auth, tls_options && called_inside(m), site);
        write(
            dir,
            module,
            &(text + &tcp_part(module, &m.internal_hosts, site)),
        )?;
        keep.push(file_name(module));
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        // Nothing written and nowhere to look: no route to remove.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && keep.is_empty() => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("module-") && name.ends_with(".yml") && !keep.contains(&name) {
            std::fs::remove_file(entry.path())
                .map_err(|e| format!("{}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// Remove `module`'s route file (none there: nothing to do).
pub fn remove(dir: &Path, module: &str) -> Result<(), String> {
    let path = dir.join(file_name(module));
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Write `text` as `module`'s route file, aside then renamed; unchanged,
/// it is left as it is (Traefik reloads on every write).
pub(crate) fn write(dir: &Path, module: &str, text: &str) -> Result<(), String> {
    let path = dir.join(file_name(module));
    if std::fs::read_to_string(&path).is_ok_and(|t| t == text) {
        return Ok(());
    }
    let aside = dir.join(format!(".{}.tmp", file_name(module)));
    std::fs::write(&aside, text)
        .and_then(|()| std::fs::rename(&aside, &path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
#[path = "routes_tests.rs"]
mod tests;
