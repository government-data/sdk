use std::path::{Path, PathBuf};

use super::{on_master, OnMaster};
use crate::command::fake::Fake;
use crate::compose::DockerCompose;
use crate::host::Compose;
use crate::paths::Paths;

const LAKE_MANIFEST: &str = "name: lake-rustfs\nversion: 0.4.0\n\
    topology:\n  roles:\n    - { name: lake, services: [rustfs, gate, admin], strategy: all }\n\
    health:\n  services: [rustfs, gate, admin]\n";
const LAKE_COMPOSE: &str = "services:\n  rustfs: { image: \"${IMAGE_RUSTFS:?}\" }\n  \
    gate: { image: \"${IMAGE_GATE:?}\" }\n  admin: { image: \"${IMAGE_ADMIN:?}\" }\n";
const MIXED_MANIFEST: &str = "name: mixed\nversion: 0.1.0\n\
    topology:\n  roles:\n    - { name: edge, services: [agent], strategy: one }\n\
    health:\n  services: [server, agent]\n  checks:\n    \
    - { service: agent, command: [agent, health], timeout_secs: 5 }\n";
const MIXED_COMPOSE: &str = "services:\n  server: { image: s }\n  agent: { image: a }\n";

fn manifest(text: &str) -> module_manifest::Manifest {
    module_manifest::Manifest::parse(text).unwrap()
}

fn root(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("agent-master-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `module` put under `root` with its manifest and compose file, installed
/// alone, with `fake` as the runner.
fn installed(root: &Path, module: &str, manifest: &str, compose: &str) -> DockerCompose {
    let current = root
        .join("opt/government-data")
        .join(module)
        .join("current");
    std::fs::create_dir_all(&current).unwrap();
    std::fs::write(current.join("module.yaml"), manifest).unwrap();
    std::fs::write(current.join("compose.yml"), compose).unwrap();
    DockerCompose::new(&Paths::under(root))
}

fn modules(module: &str, version: &str) -> updater::state::Modules {
    let m = updater::state::Module {
        version: version.into(),
        images: Default::default(),
    };
    updater::state::Modules::from([(module.to_string(), m)])
}

#[test]
fn a_role_s_services_are_not_the_master_s() {
    let lake = on_master(&manifest(LAKE_MANIFEST), LAKE_COMPOSE).unwrap();
    assert_eq!(lake, OnMaster::Only(Vec::new()));
    let mixed = on_master(&manifest(MIXED_MANIFEST), MIXED_COMPOSE).unwrap();
    assert_eq!(mixed, OnMaster::Only(vec!["server".into()]));
    assert!(mixed.runs("server") && !mixed.runs("agent"));
    let plain = on_master(&manifest("name: docs\nversion: 0.2.0\n"), "not yaml: [").unwrap();
    assert_eq!(plain, OnMaster::All);
    assert!(on_master(&manifest(LAKE_MANIFEST), "services: [").is_err());
}

#[test]
fn a_module_of_roles_alone_is_not_started_stopped_or_checked_here() {
    let r = root("lake");
    let fake = std::rc::Rc::new(Fake::default());
    let mut c = installed(&r, "lake-rustfs", LAKE_MANIFEST, LAKE_COMPOSE);
    c.runner = Box::new(Shared(fake.clone()));
    Compose::put_version(&c, "1.3.0", &modules("lake-rustfs", "0.4.0"), &[]).unwrap();
    c.start().unwrap();
    c.modules_healthy().unwrap();
    c.stop().unwrap();
    c.down_one("lake-rustfs").unwrap();
    assert!(fake.lines().is_empty(), "{:?}", fake.lines());
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn a_mixed_module_starts_and_checks_only_its_master_services() {
    let r = root("mixed");
    let server = r#"{"Service":"server","State":"running","Health":"healthy"}"#;
    let fake = std::rc::Rc::new(Fake::default().answer(" ps ", Ok(server)));
    let mut c = installed(&r, "mixed", MIXED_MANIFEST, MIXED_COMPOSE);
    c.runner = Box::new(Shared(fake.clone()));
    Compose::put_version(&c, "1.3.0", &modules("mixed", "0.1.0"), &[]).unwrap();
    c.start().unwrap();
    c.modules_healthy().unwrap();
    let lines = fake.lines();
    let up = lines.iter().find(|l| l.contains(" up ")).unwrap();
    assert!(up.ends_with("--wait-timeout 300 server"), "{up}");
    assert!(!lines.iter().any(|l| l.contains(" exec ")), "{lines:?}");
    std::fs::remove_dir_all(r).unwrap();
}

/// A fake the test keeps a handle on.
struct Shared(std::rc::Rc<Fake>);
impl crate::command::Runner for Shared {
    fn run(&self, cmd: &crate::command::Cmd) -> Result<String, String> {
        self.0.run(cmd)
    }
}
