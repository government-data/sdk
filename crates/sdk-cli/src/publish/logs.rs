//! Every module logs by one contract (decision 0027): each service of a
//! package's `compose.yml` uses Docker's `local` logging driver kept to at
//! most 2 files of 10 MB (`options: { max-size: "10m", max-file: "2" }`:
//! the disk is only a buffer until Alloy ships the lines to Loki), and its
//! `qd.logs` label, when it has one, is a way the observability
//! module's collector reads (`json`, `text`) or `off`. `publish` refuses a
//! version whose packages break either, naming every service.

use super::input::LocalPackage;

/// The values of the `qd.logs` label.
pub const FORMATS: &[&str] = &["json", "text", "off"];

/// The largest `max-size` a service's `local` driver may keep, in bytes.
pub const MAX_SIZE: u64 = 10 * 1024 * 1024;
/// The most `max-file` a service's `local` driver may keep.
pub const MAX_FILES: u64 = 2;

/// Docker's size (`10m`, `512k`, `1g`, or bytes), in bytes; `None` when it
/// is not one.
fn bytes(text: &str) -> Option<u64> {
    let t = text.trim().to_ascii_lowercase();
    let t = t.strip_suffix('b').unwrap_or(&t);
    let (digits, unit) = match t.chars().last()? {
        'k' => (&t[..t.len() - 1], 1024),
        'm' => (&t[..t.len() - 1], 1024 * 1024),
        'g' => (&t[..t.len() - 1], 1024 * 1024 * 1024),
        _ => (t, 1),
    };
    let n: u64 = digits.trim().parse().ok()?;
    n.checked_mul(unit)
}

/// A driver option as text (Compose takes `"2"` and `2` alike).
fn option(service: &serde_json::Value, key: &str) -> Option<String> {
    match service.pointer(&format!("/logging/options/{key}"))? {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// What is wrong in a `local` driver's options: it must name both, and
/// neither bigger than the contract's.
fn options_faults(module: &str, name: &str, service: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    match option(service, "max-size") {
        None => out.push(format!(
            "{module}/{name}: logging.options.max-size is unset, not at most \"10m\""
        )),
        Some(v) => match bytes(&v) {
            Some(b) if b > 0 && b <= MAX_SIZE => {}
            _ => out.push(format!(
                "{module}/{name}: logging.options.max-size is {v:?}, not at most \"10m\""
            )),
        },
    }
    match option(service, "max-file") {
        None => out.push(format!(
            "{module}/{name}: logging.options.max-file is unset, not at most \"2\""
        )),
        Some(v) => match v.trim().parse::<u64>() {
            Ok(n) if (1..=MAX_FILES).contains(&n) => {}
            _ => out.push(format!(
                "{module}/{name}: logging.options.max-file is {v:?}, not at most \"2\""
            )),
        },
    }
    out
}

/// What is wrong in `module`'s `compose.yml` (`text`), one entry per fault.
pub fn faults(module: &str, text: &str) -> Vec<String> {
    let compose: serde_json::Value = match serde_saphyr::from_str(text) {
        Ok(v) => v,
        Err(e) => return vec![format!("{module}: compose.yml: {e}")],
    };
    let Some(services) = compose.get("services").and_then(|s| s.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, service) in services {
        let driver = service
            .pointer("/logging/driver")
            .and_then(|d| d.as_str())
            .unwrap_or("");
        if driver != "local" {
            out.push(format!(
                "{module}/{name}: logging.driver is {:?}, not \"local\"",
                if driver.is_empty() { "unset" } else { driver }
            ));
        } else {
            out.extend(options_faults(module, name, service));
        }
        if let Some(value) = label(service, "qd.logs") {
            if !FORMATS.contains(&value.as_str()) {
                out.push(format!(
                    "{module}/{name}: qd.logs is {value:?}, not one of {}",
                    FORMATS.join(", ")
                ));
            }
        }
    }
    out
}

/// A service's label, from `labels:` as a map or as `key=value` items.
fn label(service: &serde_json::Value, key: &str) -> Option<String> {
    match service.get("labels")? {
        serde_json::Value::Object(map) => map.get(key).map(|v| match v {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        }),
        serde_json::Value::Array(items) => items.iter().find_map(|i| {
            let (k, v) = i.as_str()?.split_once('=')?;
            (k == key).then(|| v.to_string())
        }),
        _ => None,
    }
}

/// Every package's faults; a package without `compose.yml` has none, and
/// one that cannot be read is left to the checks that read it (as its
/// manifest is in `publish`).
pub fn check(packages: &[LocalPackage]) -> Result<(), String> {
    let mut all = Vec::new();
    for p in packages {
        if let Ok(Some(text)) = compose(p) {
            all.extend(faults(&p.module, &text));
        }
    }
    if all.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "logs do not follow the modules' contract (decision 0027):\n  {}",
            all.join("\n  ")
        ))
    }
}

/// `p`'s `compose.yml` (none: its package has none).
fn compose(p: &LocalPackage) -> Result<Option<String>, String> {
    use rand_core::RngCore;
    let dir = std::env::temp_dir().join(format!(
        "qsdk-compose-{}-{:016x}",
        std::process::id(),
        rand_core::OsRng.next_u64()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = dir.join("package.tar.gz");
    let files = dir.join("x");
    let read = std::fs::write(&file, &p.bytes)
        .map_err(|e| format!("{}: {e}", file.display()))
        .and_then(|()| agent::package_archive::extract(&file, &files))
        .and_then(
            |()| match std::fs::read_to_string(files.join("compose.yml")) {
                Ok(t) => Ok(Some(t)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.to_string()),
            },
        );
    let _ = std::fs::remove_dir_all(&dir);
    read.map_err(|e| format!("{}: {e}", p.module))
}

#[cfg(test)]
mod tests {
    use super::faults;

    #[test]
    fn a_service_through_an_anchor_with_the_local_driver_passes() {
        let text = "x-hardened: &hardened\n  logging:\n    driver: local\n    \
                    options: { max-size: \"10m\", max-file: \"2\" }\n\
                    services:\n  a:\n    <<: *hardened\n    labels:\n      qd.logs: text\n  \
                    b:\n    logging: { driver: local, options: { max-size: 5m, max-file: 1 } }\n    \
                    labels: [\"qd.logs=off\", \"x=y\"]\n";
        assert_eq!(faults("m", text), Vec::<String>::new());
    }

    #[test]
    fn every_service_without_the_driver_or_with_an_unknown_format_is_named() {
        let text = "services:\n  a:\n    image: x\n  b:\n    logging: { driver: json-file }\n    \
                    labels: { qd.logs: logfmt }\n";
        assert_eq!(
            faults("m", text),
            [
                "m/a: logging.driver is \"unset\", not \"local\"",
                "m/b: logging.driver is \"json-file\", not \"local\"",
                "m/b: qd.logs is \"logfmt\", not one of json, text, off",
            ]
        );
    }

    #[test]
    fn a_local_driver_without_its_options_or_with_bigger_ones_is_named() {
        let text = "services:\n  a:\n    logging: { driver: local }\n  \
                    b:\n    logging: { driver: local, options: { max-size: 20m, max-file: \"5\" } }\n  \
                    c:\n    logging: { driver: local, options: { max-size: 1g } }\n  \
                    d:\n    logging: { driver: local, options: { max-size: lots, max-file: \"0\" } }\n  \
                    e:\n    logging: { driver: local, options: { max-size: 10240k, max-file: 2 } }\n";
        assert_eq!(
            faults("m", text),
            [
                "m/a: logging.options.max-size is unset, not at most \"10m\"",
                "m/a: logging.options.max-file is unset, not at most \"2\"",
                "m/b: logging.options.max-size is \"20m\", not at most \"10m\"",
                "m/b: logging.options.max-file is \"5\", not at most \"2\"",
                "m/c: logging.options.max-size is \"1g\", not at most \"10m\"",
                "m/c: logging.options.max-file is unset, not at most \"2\"",
                "m/d: logging.options.max-size is \"lots\", not at most \"10m\"",
                "m/d: logging.options.max-file is \"0\", not at most \"2\"",
            ]
        );
    }

    #[test]
    fn docker_sizes_are_read_in_bytes() {
        use super::bytes;
        assert_eq!(bytes("10m"), Some(10 * 1024 * 1024));
        assert_eq!(bytes("10M"), Some(10 * 1024 * 1024));
        assert_eq!(bytes("512k"), Some(512 * 1024));
        assert_eq!(bytes("1g"), Some(1024 * 1024 * 1024));
        assert_eq!(bytes("1000"), Some(1000));
        assert_eq!(bytes("10mb"), Some(10 * 1024 * 1024));
        assert_eq!(bytes("m"), None);
        assert_eq!(bytes(""), None);
    }
}
