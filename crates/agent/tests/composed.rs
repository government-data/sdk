//! The agent's host composed of fake adapters: the engine runs an update
//! end to end through it, and each `Host` method reaches its adapter.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use agent::host::{
    Adapters, AgentHost, Api, Clock, Cloud, Compose, Database, Features, InstalledModule, Packages,
};
use agent::paths::Paths;
use chrono::{DateTime, TimeZone, Utc};
use module_manifest::Manifest;
use updater::engine::{
    advance, CloudError, Drain, Host, Installed, Offer, OfferedPackage, Replica, ReplicaState, Who,
};
use updater::policy::Orders;
use updater::state::{Module, ModulePackage, Modules, Outcome, OutcomeKind, Phase, State};

/// What every fake shares: what was called, and what runs.
#[derive(Default)]
struct World {
    calls: RefCell<Vec<String>>,
    /// The version up, and the one government-data answers.
    up: RefCell<String>,
    /// The version government-data answers, when it is not the one up.
    answers: RefCell<Option<String>>,
    api_down: Cell<bool>,
    /// The modules are unhealthy, whatever version runs.
    unhealthy: Cell<bool>,
    /// Restoring the database fails.
    restore_fails: Cell<bool>,
    now: Cell<i64>,
    /// government-data lists `role-secrets`, and its manifest declares a role
    /// with a secret.
    role_secrets: Cell<bool>,
    /// government-data's `/version` does not answer (its API just started).
    features_down: Cell<bool>,
    /// Each downloaded package's `module.yaml`, by its path.
    package_manifests: RefCell<BTreeMap<PathBuf, String>>,
}

impl World {
    fn note(&self, s: impl Into<String>) {
        self.calls.borrow_mut().push(s.into());
    }
    fn did(&self, prefix: &str) -> bool {
        self.calls.borrow().iter().any(|c| c.starts_with(prefix))
    }
    fn count(&self, call: &str) -> usize {
        self.calls.borrow().iter().filter(|c| *c == call).count()
    }
}

fn modules(version: &str) -> Modules {
    let image = format!("r/qd/api@sha256:{}", "a".repeat(64));
    let module = Module {
        version: version.into(),
        images: BTreeMap::from([("api".to_string(), image)]),
    };
    Modules::from([("core".to_string(), module)])
}

struct FakeCloud(Rc<World>);
impl Cloud for FakeCloud {
    fn check(&self, _installed: &str) -> Result<Offer, CloudError> {
        self.0.note("cloud:check");
        Ok(Offer {
            version: "1.3.0".into(),
            modules: modules("1.3.0"),
            packages: vec![OfferedPackage {
                module: "core".into(),
                key: "packages/core/1.3.0.tar.gz".into(),
                sha256: "b".repeat(64),
                provides: Vec::new(),
                requires: Vec::new(),
            }],
            notes: String::new(),
            registry: None,
            agent: None,
            urgent: false,
            support: None,
        })
    }
    fn report(&self, o: &Outcome) {
        self.0.note(format!("cloud:report:{:?}", o.kind));
    }
    fn report_replica_refused(&self, o: &Outcome) {
        self.0.note(format!("cloud:replica_refused:{}", o.version));
    }
    fn download_package(&self, _o: &Offer, p: &OfferedPackage) -> Result<PathBuf, String> {
        self.0.note(format!("cloud:download:{}", p.key));
        Ok(format!("/packages/{}-1.3.0.tar.gz", p.module).into())
    }
    fn pull_images(&self, o: &Offer) -> Result<(), String> {
        self.0.note(format!("cloud:pull:{}", o.version));
        Ok(())
    }
}

struct FakeCompose(Rc<World>);
impl Compose for FakeCompose {
    fn put_version(&self, version: &str, _m: &Modules, order: &[String]) -> Result<(), String> {
        self.0
            .note(format!("compose:put:{version}:{}", order.join(",")));
        *self.0.up.borrow_mut() = version.into();
        Ok(())
    }
    fn start(&self) -> Result<(), String> {
        self.0.note("compose:start");
        Ok(())
    }
    fn stop(&self) -> Result<(), String> {
        self.0.note("compose:stop");
        Ok(())
    }
    fn installed(&self) -> Result<Installed, String> {
        let up = self.0.up.borrow().clone();
        Ok(Installed {
            modules: modules(&up),
            version: up,
        })
    }
    fn modules_healthy(&self) -> Result<(), String> {
        self.0.note("compose:healthy");
        if self.0.unhealthy.get() {
            return Err("api is unhealthy".into());
        }
        Ok(())
    }
    fn manifest(&self, module: &str) -> Result<Option<Manifest>, String> {
        let mut text =
            format!("name: {module}\nversion: 1.0.0\ndrain: {{ path: /internal/drain }}\n");
        if self.0.role_secrets.get() {
            text.push_str(
                "topology: { roles: [{ name: worker, services: [api], strategy: one, \
                 secrets: [shared] }] }\n",
            );
        }
        Ok((module == "core").then(|| Manifest::parse(&text).unwrap()))
    }
    fn roles(&self, _module: &str, manifest: &Manifest) -> Vec<agent::module_roles::ModuleRole> {
        let Some(t) = &manifest.topology else {
            return Vec::new();
        };
        t.roles
            .iter()
            .map(|r| agent::module_roles::ModuleRole {
                name: r.name.clone(),
                strategy: r.strategy.as_str().into(),
                services: r.services.clone(),
                images: Vec::new(),
                files: Vec::new(),
                env: BTreeMap::new(),
                uid: 0,
                every_machine: false,
            })
            .collect()
    }
}

struct FakeDatabase(Rc<World>);
impl Database for FakeDatabase {
    fn back_up(&self, _dump: &[Replica]) -> Result<PathBuf, String> {
        self.0.note("database:back_up");
        Ok("/var/lib/government-data/backups/1".into())
    }
    fn restore(&self, _b: &Path) -> Result<(), String> {
        self.0.note("database:restore");
        if self.0.restore_fails.get() {
            return Err("pg_restore failed on scratch".into());
        }
        Ok(())
    }
}

struct FakePackages(Rc<World>);
impl Packages for FakePackages {
    fn free_space(&self) -> Result<(), String> {
        self.0.note("packages:space");
        Ok(())
    }
    fn save(&self, module: &str, version: &str) -> Result<(PathBuf, Vec<String>), String> {
        self.0.note(format!("packages:save:{module}:{version}"));
        Ok(("/releases/1.2.0".into(), vec!["compose.yml".into()]))
    }
    fn manifest(&self, _p: &Path) -> Result<Vec<String>, String> {
        Ok(vec!["compose.yml".into()])
    }
    fn module_manifest(&self, p: &Path) -> Result<Option<Manifest>, String> {
        let text = self.0.package_manifests.borrow().get(p).cloned();
        text.map(|t| Manifest::parse(&t).map_err(|e| e.to_string()))
            .transpose()
    }
    fn put(&self, module: &str, p: &Path, _remove: &[String]) -> Result<(), String> {
        self.0
            .note(format!("packages:put:{module}:{}", p.display()));
        Ok(())
    }
    fn install_commands(&self) -> Result<(), String> {
        self.0.note("packages:commands");
        Ok(())
    }
}

struct FakeApi(Rc<World>);
impl Api for FakeApi {
    fn put_state(&self, s: &State) -> Result<(), String> {
        if self.0.api_down.get() {
            return Err("connection refused".into());
        }
        self.0.note(format!("api:state:{}", s.phase.name()));
        Ok(())
    }
    fn orders(&self) -> Orders {
        Orders::default()
    }
    fn maintenance(&self, reason: Option<&str>, _l: Duration) -> Result<(), String> {
        self.0.note(format!("api:maintenance:{}", reason.is_some()));
        Ok(())
    }
    fn drain(&self, _h: Duration) -> Result<Drain, String> {
        Ok(Drain {
            drained: true,
            ..Drain::default()
        })
    }
    fn put_role_secrets(
        &self,
        module: &str,
        secrets: &agent::role_secrets::RoleSecrets,
    ) -> Result<(), String> {
        let roles: Vec<String> = secrets
            .roles
            .iter()
            .map(|(role, values)| {
                let v: Vec<&str> = values.values().map(|s| s.expose()).collect();
                format!("{role}={}", v.join(","))
            })
            .collect();
        self.0
            .note(format!("api:role-secrets:{module}:{}", roles.join(";")));
        Ok(())
    }
    fn put_modules(&self, modules: &[InstalledModule]) -> Result<(), String> {
        if self.0.api_down.get() {
            return Err("connection refused".into());
        }
        let names: Vec<String> = modules
            .iter()
            .map(|m| {
                let drain = m.drain_path.as_deref().unwrap_or("-");
                format!("{}@{}{drain}", m.name, m.version)
            })
            .collect();
        self.0.note(format!("api:modules:{}", names.join(",")));
        Ok(())
    }
    fn features(&self) -> Result<Features, String> {
        if self.0.features_down.get() {
            return Err("connection refused".into());
        }
        let listed = if self.0.role_secrets.get() {
            vec![Features::ROLE_SECRETS.to_string()]
        } else {
            Vec::new()
        };
        Ok(Features(listed.into_iter().collect()))
    }
    fn replica(&self, _module: &str) -> Result<ReplicaState, String> {
        Ok(ReplicaState::InSync)
    }
    fn version(&self) -> Result<String, String> {
        let answers = self.0.answers.borrow().clone();
        Ok(answers.unwrap_or_else(|| self.0.up.borrow().clone()))
    }
}

struct FakeClock(Rc<World>);
impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        Utc.timestamp_opt(self.0.now.get(), 0).unwrap()
    }
    fn wait(&self, d: Duration) {
        let secs = i64::try_from(d.as_secs()).unwrap();
        self.0.now.set(self.0.now.get() + secs);
    }
}

fn host(name: &str) -> (Rc<World>, AgentHost, PathBuf) {
    let world = Rc::new(World::default());
    *world.up.borrow_mut() = "1.2.0".into();
    world.now.set(
        Utc.with_ymd_and_hms(2026, 11, 21, 3, 0, 0)
            .unwrap()
            .timestamp(),
    );
    let root = std::env::temp_dir().join(format!("agent-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let state_file = Paths::under(&root).state_file();
    let adapters = Adapters {
        cloud: Box::new(FakeCloud(world.clone())),
        compose: Box::new(FakeCompose(world.clone())),
        database: Box::new(FakeDatabase(world.clone())),
        packages: Box::new(FakePackages(world.clone())),
        api: Box::new(FakeApi(world.clone())),
        provision: Box::new(agent::modules::provisioner::Provisioner::new(
            &Paths::under(&root),
            None,
            "unused",
        )),
        clock: Box::new(FakeClock(world.clone())),
    };
    (world, AgentHost::new(adapters, state_file.clone()), root)
}

#[test]
fn an_update_runs_through_every_adapter_and_its_state_is_on_disk() {
    let (world, host, root) = host("update");
    let mut s = State::new("1.2.0");
    advance(&host, &mut s, Who::Person).unwrap();
    assert_eq!(s.installed_version, "1.3.0");
    assert_eq!(s.last.as_ref().unwrap().kind, OutcomeKind::Updated);
    for call in [
        "cloud:check",
        "packages:space",
        "cloud:download:packages/core/1.3.0.tar.gz",
        "cloud:pull:1.3.0",
        "api:maintenance:true",
        "database:back_up",
        "packages:save:core:1.2.0",
        "packages:put:core:/packages/core-1.3.0.tar.gz",
        "compose:put:1.3.0:core",
        "compose:start",
        "api:modules:core@1.3.0/internal/drain",
        "compose:healthy",
        "packages:commands",
        "api:maintenance:false",
        "cloud:report:Updated",
        "api:state:applying",
    ] {
        assert!(world.did(call), "{call}: {:#?}", world.calls.borrow());
    }
    // The state file holds what the engine stored last.
    let stored = State::load(&Paths::under(&root).state_file()).unwrap();
    assert_eq!(stored, Some(s));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_version_that_does_not_answer_as_expected_goes_back() {
    let (world, host, root) = host("rollback");
    // government-data keeps answering the old version.
    *world.answers.borrow_mut() = Some("1.2.0".into());
    let mut s = State::new("1.2.0");
    advance(&host, &mut s, Who::Person).unwrap();
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::RolledBack);
    assert!(
        last.detail.contains("1.2.0 answers, not 1.3.0"),
        "{}",
        last.detail
    );
    assert!(world.did("compose:put:1.2.0"));
    assert_eq!(s.phase, Phase::Idle);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn government_data_is_told_the_installed_modules_at_start_after_going_back_and_until_it_hears() {
    let (world, host, root) = host("modules");
    host.tell_modules_if_untold();
    host.tell_modules_if_untold();
    assert_eq!(world.count("api:modules:core@1.2.0/internal/drain"), 1);
    // A version that does not answer goes back: told after each start.
    *world.answers.borrow_mut() = Some("1.2.0".into());
    let mut s = State::new("1.2.0");
    advance(&host, &mut s, Who::Person).unwrap();
    let calls = world.calls.borrow().clone();
    let told: Vec<&String> = calls
        .iter()
        .filter(|c| c.starts_with("api:modules"))
        .collect();
    assert_eq!(
        told,
        [
            "api:modules:core@1.2.0/internal/drain",
            "api:modules:core@1.3.0/internal/drain",
            "api:modules:core@1.2.0/internal/drain",
        ]
    );
    // Not heard: told again before the next round, until it is.
    world.api_down.set(true);
    host.tell_modules();
    world.api_down.set(false);
    world.calls.borrow_mut().clear();
    host.tell_modules_if_untold();
    host.tell_modules_if_untold();
    assert_eq!(world.count("api:modules:core@1.2.0/internal/drain"), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn without_the_api_the_state_is_still_written() {
    let (world, host, root) = host("no-api");
    world.api_down.set(true);
    let mut s = State::new("1.2.0");
    advance(&host, &mut s, Who::Person).unwrap();
    assert_eq!(s.installed_version, "1.3.0");
    assert!(!world.did("api:state"));
    let stored = State::load(&Paths::under(&root).state_file()).unwrap();
    assert_eq!(stored.unwrap().installed_version, "1.3.0");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_restore_that_fails_leaves_every_module_stopped_and_is_reported() {
    let (world, host, root) = host("restore-fails");
    world.unhealthy.set(true);
    world.restore_fails.set(true);
    let mut s = State::new("1.2.0");
    advance(&host, &mut s, Who::Person).unwrap();
    assert!(matches!(s.phase, Phase::Critical { .. }), "{:?}", s.phase);
    let last = s.last.as_ref().unwrap();
    assert_eq!(last.kind, OutcomeKind::Critical);
    assert!(
        last.detail.contains("pg_restore failed on scratch"),
        "{}",
        last.detail
    );
    assert!(
        last.detail.contains("every module is left stopped"),
        "{}",
        last.detail
    );
    let calls = world.calls.borrow().clone();
    let restore = calls.iter().position(|c| c == "database:restore").unwrap();
    // Stopped before the restore and again after it failed; nothing starts.
    assert_eq!(calls[restore - 1], "compose:stop");
    assert_eq!(calls[restore + 1], "compose:stop");
    assert!(
        !calls[restore..].iter().any(|c| c == "compose:start"),
        "{calls:#?}"
    );
    assert!(world.did("cloud:report:Critical"));
    // Critical: the next round does nothing by itself.
    world.calls.borrow_mut().clear();
    advance(&host, &mut s, Who::Service).unwrap();
    assert!(!world.did("compose:start"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_role_s_secrets_follow_the_modules_list_only_for_a_core_that_takes_them() {
    let (world, host, root) = host("role-secrets");
    host.tell_modules();
    assert!(!world.did("api:role-secrets"), "no role declares a secret");
    world.role_secrets.set(true);
    let dir = Paths::under(&root).install_dir().join("core/secrets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("shared"), "invented-value").unwrap();
    world.calls.borrow_mut().clear();
    host.tell_modules();
    let calls = world.calls.borrow().clone();
    assert!(calls[0].starts_with("api:modules:"), "{calls:?}");
    assert_eq!(calls[1], "api:role-secrets:core:worker=invented-value");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn modules_are_not_told_while_the_core_s_features_are_unknown() {
    let (world, host, root) = host("features-unknown");
    world.role_secrets.set(true);
    let dir = Paths::under(&root).install_dir().join("core/secrets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("shared"), "invented-value").unwrap();
    world.features_down.set(true);
    host.tell_modules();
    assert!(!world.did("api:modules"), "told without its features");
    world.features_down.set(false);
    host.tell_modules_if_untold();
    assert!(world.did("api:modules"));
    assert!(world.did("api:role-secrets:core:worker=invented-value"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn packages_whose_trino_releases_differ_are_refused_naming_both() {
    let (world, host, root) = host("trino-skew");
    let engine = |trino: u32| {
        format!(
            "name: engine-trino\nversion: 0.1.4\nprovides:\n  capabilities:\n    \
             - {{ name: trino-cluster, version: {trino}, protocols: [trino-internal] }}\n"
        )
    };
    let query = "name: query-trino\nversion: 0.2.2\nrequires:\n  capabilities:\n    \
                 - { name: trino-cluster, version: 484, protocols: [trino-internal] }\n";
    let packages = [
        ModulePackage {
            module: "engine-trino".into(),
            path: "/packages/engine-trino.tar.gz".into(),
        },
        ModulePackage {
            module: "query-trino".into(),
            path: "/packages/query-trino.tar.gz".into(),
        },
        // A package without a manifest is not checked.
        ModulePackage {
            module: "docs".into(),
            path: "/packages/docs.tar.gz".into(),
        },
    ];
    let put = |trino: u32| {
        *world.package_manifests.borrow_mut() = BTreeMap::from([
            (packages[0].path.clone(), engine(trino)),
            (packages[1].path.clone(), query.to_string()),
        ]);
    };
    put(484);
    host.check_packages(&packages).unwrap();
    put(483);
    let err = host.check_packages(&packages).unwrap_err();
    assert!(
        err.contains(
            "query-trino 0.2.2 requires trino-cluster 484, and engine-trino 0.1.4 provides \
             trino-cluster 483"
        ),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_module_requiring_another_core_than_the_release_carries_is_refused() {
    let (world, host, root) = host("requires-core");
    let core = |v: &str| format!("name: core\nversion: {v}\n");
    let quality =
        |range: &str| format!("name: quality\nversion: 0.2.0\nrequires:\n  core: \"{range}\"\n");
    let core_pkg = ModulePackage {
        module: "core".into(),
        path: "/packages/core.tar.gz".into(),
    };
    let quality_pkg = ModulePackage {
        module: "quality".into(),
        path: "/packages/quality.tar.gz".into(),
    };
    let put = |entries: &[(&ModulePackage, String)]| {
        *world.package_manifests.borrow_mut() = entries
            .iter()
            .map(|(p, text)| (p.path.clone(), text.clone()))
            .collect();
    };
    let both = [core_pkg.clone(), quality_pkg.clone()];
    put(&[
        (&core_pkg, core("1.5.0")),
        (&quality_pkg, quality(">=1.5.0")),
    ]);
    host.check_packages(&both).unwrap();
    put(&[
        (&core_pkg, core("1.4.0")),
        (&quality_pkg, quality(">=1.5.0")),
    ]);
    let err = host.check_packages(&both).unwrap_err();
    assert!(
        err.contains("quality 0.2.0 requires the core >=1.5.0, and the core would be 1.4.0"),
        "{err}"
    );
    // A release without the core: the installed one (1.0.0 here).
    let alone = [quality_pkg.clone()];
    put(&[(&quality_pkg, quality(">=1.0.0"))]);
    host.check_packages(&alone).unwrap();
    put(&[(&quality_pkg, quality(">=1.5.0"))]);
    assert!(host.check_packages(&alone).is_err());
    let _ = std::fs::remove_dir_all(root);
}
