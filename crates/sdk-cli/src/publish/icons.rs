//! A module's menu icon (decision 0022) is a file of its package: the agent
//! reads it from there and, when it is missing or refused, tells the core
//! the entry without it, with a warning only on the installation. `publish`
//! refuses a version whose package names an icon it does not carry, or one
//! the agent would refuse, naming each module, so an entry cannot lose its
//! icon unseen (observability's throwaway packages once left it out).

use std::path::Path;

use super::input::LocalPackage;

/// What is wrong with `module`'s icon `path` in the package at `dir`.
pub fn fault(module: &str, path: &str, dir: &Path) -> Option<String> {
    match std::fs::read(dir.join(path)) {
        Ok(bytes) => agent::menu_icon::check(&bytes)
            .err()
            .map(|why| format!("{module}: menu.icon {path}: {why}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Some(format!("{module}: menu.icon {path} is not in the package"))
        }
        Err(e) => Some(format!("{module}: menu.icon {path}: {e}")),
    }
}

/// Every package's icon faults; a package without a manifest, or whose
/// files cannot be read, is left to the checks that read them.
pub fn check(
    packages: &[LocalPackage],
    manifests: &std::collections::BTreeMap<String, module_manifest::Manifest>,
) -> Result<(), String> {
    let mut all = Vec::new();
    for p in packages {
        let Some(path) = manifests
            .get(&p.module)
            .and_then(|m| m.menu.as_ref())
            .and_then(|menu| menu.icon.clone())
        else {
            continue;
        };
        if let Ok(Some(f)) = super::volumes::with_files(p, |dir| Ok(fault(&p.module, &path, dir))) {
            all.push(f);
        }
    }
    if all.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "menu icons missing or refused (decision 0022):\n  {}",
            all.join("\n  ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::fault;

    const ICON: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\">\
                        <path d=\"M2 12h20\"/></svg>";

    #[test]
    fn a_missing_or_refused_icon_is_a_fault_a_plain_one_is_not() {
        let dir = std::env::temp_dir().join(format!("qsdk-icons-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            fault("observability", "icon.svg", &dir).as_deref(),
            Some("observability: menu.icon icon.svg is not in the package")
        );
        std::fs::write(dir.join("icon.svg"), format!("<!-- lucide -->\n{ICON}")).unwrap();
        assert_eq!(fault("observability", "icon.svg", &dir), None);
        std::fs::write(dir.join("icon.svg"), "<svg><script>x</script></svg>").unwrap();
        assert!(fault("observability", "icon.svg", &dir)
            .unwrap()
            .starts_with("observability: menu.icon icon.svg: "));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
