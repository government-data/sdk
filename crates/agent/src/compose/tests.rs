//! The Docker Compose adapter under a test root, with a fake runner:
//! nothing runs `docker`.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;

use updater::state::Module;

use super::*;
use crate::command::fake::Fake;
use crate::paths::Paths;

fn root(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("agent-compose-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn compose(root: &Path, fake: Fake) -> DockerCompose {
    let mut c = DockerCompose::new(&Paths::under(root));
    c.runner = Box::new(fake);
    c
}

fn digest(c: char) -> String {
    c.to_string().repeat(64)
}

/// `government-data` with `api` and `web`, `lake-rustfs` with `rustfs` and
/// `admin-api`, at `version`.
fn modules(version: &str, c: char) -> Modules {
    let m = |images: &[&str]| Module {
        version: version.into(),
        images: images
            .iter()
            .map(|i| ((*i).to_string(), format!("r/{i}@sha256:{}", digest(c))))
            .collect::<BTreeMap<_, _>>(),
    };
    Modules::from([
        ("core".to_string(), m(&["api", "web"])),
        ("lake-rustfs".to_string(), m(&["rustfs", "admin-api"])),
    ])
}

fn order(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_string()).collect()
}

#[test]
fn each_image_is_a_variable_of_its_module_s_env_and_the_rest_stays() {
    let r = root("env");
    let c = compose(&r, Fake::default());
    let env = r.join("opt/government-data/core/.env");
    std::fs::create_dir_all(env.parent().unwrap()).unwrap();
    std::fs::write(
        &env,
        "# ports\nHTTP_PORT=8080\nIMAGE_OLD=r/old@sha256:x\n\n",
    )
    .unwrap();
    c.put_version("1.4.0", &modules("1.4.0", 'a'), &[]).unwrap();
    let text = std::fs::read_to_string(&env).unwrap();
    assert_eq!(
        text,
        format!(
            "# ports\nHTTP_PORT=8080\nIMAGE_API=r/api@sha256:{a}\nIMAGE_WEB=r/web@sha256:{a}\n",
            a = digest('a')
        )
    );
    let lake = std::fs::read_to_string(r.join("opt/government-data/lake-rustfs/.env")).unwrap();
    assert!(lake.starts_with(&format!(
        "IMAGE_ADMIN_API=r/admin-api@sha256:{}\n",
        digest('a')
    )));
    let mode = std::fs::metadata(&env).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(image_variable("query-api").unwrap(), "IMAGE_QUERY_API");
    assert!(image_variable("API").is_err());
    let mut bad = modules("1.4.0", 'a');
    bad.get_mut("core")
        .unwrap()
        .images
        .insert("api".into(), "r/api@sha256:x\nEVIL=1".into());
    assert!(c.put_version("1.4.0", &bad, &[]).is_err());
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn every_module_s_env_gets_the_group_of_docker_s_socket() {
    use std::os::unix::fs::MetadataExt;
    let r = root("docker-gid");
    let c = compose(&r, Fake::default());
    let env = r.join("opt/government-data/core/.env");
    std::fs::create_dir_all(env.parent().unwrap()).unwrap();
    std::fs::write(&env, "HTTP_PORT=8080\nQD_DOCKER_GID=1\n").unwrap();
    // No socket: the line the .env has stays, none is added elsewhere.
    c.put_version("1.4.0", &modules("1.4.0", 'a'), &[]).unwrap();
    let text = std::fs::read_to_string(&env).unwrap();
    assert!(
        text.starts_with("HTTP_PORT=8080\nQD_DOCKER_GID=1\nIMAGE_API="),
        "{text}"
    );
    let lake = r.join("opt/government-data/lake-rustfs/.env");
    assert!(!std::fs::read_to_string(&lake)
        .unwrap()
        .contains("QD_DOCKER_GID"));
    // A socket: its group, in every module, once, before the images.
    let socket = r.join("var/run/docker.sock");
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    std::fs::write(&socket, "").unwrap();
    let gid = std::fs::metadata(&socket).unwrap().gid();
    c.put_version("1.4.0", &modules("1.4.0", 'a'), &[]).unwrap();
    c.put_version("1.4.0", &modules("1.4.0", 'a'), &[]).unwrap();
    let text = std::fs::read_to_string(&env).unwrap();
    let want = format!("HTTP_PORT=8080\nQD_DOCKER_GID={gid}\nIMAGE_API=");
    assert!(text.starts_with(&want), "{text}");
    assert_eq!(text.matches("QD_DOCKER_GID").count(), 1, "{text}");
    let lake = std::fs::read_to_string(&lake).unwrap();
    assert!(
        lake.starts_with(&format!("QD_DOCKER_GID={gid}\nIMAGE_ADMIN_API=")),
        "{lake}"
    );
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn the_record_keeps_the_order_and_going_back_takes_the_previous_order() {
    let r = root("record");
    let c = compose(&r, Fake::default());
    assert!(c.installed().unwrap_err().contains("no platform version"));
    c.put_version(
        "1.3.0",
        &modules("1.3.0", 'a'),
        &order(&["lake-rustfs", "core"]),
    )
    .unwrap();
    let mut next = modules("1.4.0", 'b');
    next.remove("lake-rustfs");
    c.put_version("1.4.0", &next, &order(&["core"])).unwrap();
    let rec = c.read_record().unwrap().unwrap();
    assert_eq!(rec.now.order, ["core"]);
    assert_eq!(rec.stopping, ["lake-rustfs"], "brought down when it starts");
    assert_eq!(c.installed().unwrap().version, "1.4.0");
    // The same step again changes nothing it replaced.
    c.put_version("1.4.0", &next, &order(&["core"])).unwrap();
    assert_eq!(c.read_record().unwrap().unwrap(), rec);

    // Going back: the packages are put again by name, but the version
    // starts in the order it had.
    c.put_version(
        "1.3.0",
        &modules("1.3.0", 'a'),
        &order(&["lake-rustfs", "core"])
            .into_iter()
            .rev()
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let back = c.read_record().unwrap().unwrap();
    assert_eq!(back.now.order, ["lake-rustfs", "core"]);
    assert!(back.stopping.is_empty());
    let installed = c.installed().unwrap();
    assert_eq!(installed.modules, modules("1.3.0", 'a'));
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn modules_without_an_order_start_by_name_and_compose_is_named_after_the_module() {
    let r = root("command");
    let c = compose(&r, Fake::default());
    c.put_version("1.3.0", &modules("1.3.0", 'a'), &[]).unwrap();
    assert_eq!(
        c.read_record().unwrap().unwrap().now.order,
        ["core", "lake-rustfs"]
    );
    let qd = r.join("opt/government-data/core");
    let cmd = c.compose("core", &["ps"]).unwrap();
    assert_eq!(
        cmd.line(),
        format!(
            "docker compose --project-name core --project-directory {q}/current \
             --file {q}/current/compose.yml --env-file {q}/.env ps",
            q = qd.display()
        )
    );
    assert!(c.compose("../x", &["ps"]).is_err());
    std::fs::remove_dir_all(r).unwrap();
}

fn running(fake: &Fake) -> Vec<String> {
    // Without the paths, the same for any root.
    fake.lines()
        .iter()
        .map(|l| {
            let project = l.split_whitespace().nth(3).unwrap_or("").to_string();
            let tail: Vec<&str> = l.split(".env ").nth(1).unwrap_or("").split(' ').collect();
            format!("{project} {}", tail.join(" "))
        })
        .collect()
}

#[test]
fn start_brings_down_what_the_version_no_longer_has_then_up_in_order() {
    use crate::host::Compose;
    let r = root("start");
    let fake = std::rc::Rc::new(Fake::default());
    let mut c = DockerCompose::new(&Paths::under(&r));
    c.runner = Box::new(Shared(fake.clone()));
    c.put_version(
        "1.3.0",
        &modules("1.3.0", 'a'),
        &order(&["lake-rustfs", "core"]),
    )
    .unwrap();
    std::fs::create_dir_all(r.join("opt/government-data/lake-rustfs/1.3.0")).unwrap();
    std::os::unix::fs::symlink("1.3.0", r.join("opt/government-data/lake-rustfs/current")).unwrap();
    let mut next = modules("1.4.0", 'b');
    next.remove("lake-rustfs");
    Compose::put_version(&c, "1.4.0", &next, &order(&["core"])).unwrap();
    c.start().unwrap();
    c.stop().unwrap();
    assert_eq!(
        running(&fake),
        [
            "lake-rustfs down --remove-orphans",
            "core up --detach --no-build --remove-orphans --force-recreate --wait --wait-timeout 300",
            "core stop",
        ]
    );
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn a_module_is_healthy_when_every_container_runs_and_passes_its_healthcheck() {
    use crate::host::Compose;
    let r = root("health");
    let ps = |answer: &str| {
        let fake = Fake::default()
            .answer("--project-name core", Ok(answer))
            .answer(
                "--project-name lake-rustfs",
                Ok(r#"{"Service":"rustfs","State":"running","Health":""}"#),
            );
        let c = compose(&r, fake);
        c.put_version("1.3.0", &modules("1.3.0", 'a'), &[]).unwrap();
        c.modules_healthy()
    };
    ps(concat!(
        r#"{"Service":"api","State":"running","Health":"healthy"}"#,
        "\n",
        r#"{"Service":"web","State":"running","Health":""}"#
    ))
    .unwrap();
    ps(r#"[{"Service":"api","State":"running","Health":"healthy"}]"#).unwrap();
    let err = ps(r#"{"Service":"api","State":"running","Health":"unhealthy"}"#).unwrap_err();
    assert_eq!(err, "core/api is running, unhealthy");
    let err = ps(r#"{"Service":"api","State":"exited","Health":""}"#).unwrap_err();
    assert_eq!(err, "core/api is exited");
    assert_eq!(ps("").unwrap_err(), "core has no container");
    assert!(ps("not json").is_err());
    let failing = compose(&r, Fake::default().answer(" up ", Err("docker said no")));
    failing
        .put_version("1.3.0", &modules("1.3.0", 'a'), &[])
        .unwrap();
    assert!(failing.start().unwrap_err().contains("docker said no"));
    std::fs::remove_dir_all(r).unwrap();
}

/// A fake the test keeps a handle on.
struct Shared(std::rc::Rc<Fake>);
impl Runner for Shared {
    fn run(&self, cmd: &Cmd) -> Result<String, String> {
        self.0.run(cmd)
    }
}

#[test]
fn a_manifest_s_health_adds_its_services_and_its_checks_to_the_floor() {
    use crate::host::Compose;
    let r = root("manifest");
    let current = r.join("opt/government-data/core/current");
    std::fs::create_dir_all(&current).unwrap();
    std::fs::write(
        current.join("module.yaml"),
        "name: core\nversion: 1.3.0\nhealth:\n  services: [api, worker]\n  \
         checks:\n    - { service: api, command: [core, health], timeout_secs: 20 }\n",
    )
    .unwrap();
    let lake = r#"{"Service":"rustfs","State":"running","Health":""}"#;
    let api = r#"{"Service":"api","State":"running","Health":"healthy"}"#;
    let worker = r#"{"Service":"worker","State":"running","Health":""}"#;
    let healthy = |ps: &str, check: Result<&str, &str>| {
        let fake = std::rc::Rc::new(
            Fake::default()
                .answer("exec -T api core health", check)
                .answer("--project-name core", Ok(ps))
                .answer("--project-name lake-rustfs", Ok(lake)),
        );
        let mut c = compose(&r, Fake::default());
        c.runner = Box::new(Shared(fake.clone()));
        c.put_version("1.3.0", &modules("1.3.0", 'a'), &[]).unwrap();
        (c.modules_healthy(), fake.lines())
    };
    let (ok, ran) = healthy(&format!("{api}\n{worker}"), Ok(""));
    ok.unwrap();
    let check = ran.iter().find(|l| l.contains(" exec ")).unwrap();
    assert!(check.starts_with("timeout --kill-after=5 20 docker compose --project-name core"));
    assert!(check.ends_with(".env exec -T api core health"), "{check}");
    assert!(!ran
        .iter()
        .any(|l| l.contains("lake-rustfs") && l.contains(" exec ")));
    let (err, _) = healthy(api, Ok(""));
    assert_eq!(err.unwrap_err(), "core/worker has no container");
    let (err, _) = healthy(&format!("{api}\n{worker}"), Err("exit status: 1"));
    assert_eq!(
        err.unwrap_err(),
        "core/api: the check core failed: exit status: 1"
    );
    std::fs::write(current.join("module.yaml"), "name: other\nversion: 1.3.0\n").unwrap();
    let (err, _) = healthy(&format!("{api}\n{worker}"), Ok(""));
    assert!(err.unwrap_err().contains("names the module \"other\""));
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn a_module_s_manifest_is_read_where_its_package_was_put() {
    use crate::host::Compose;
    let r = root("drain-path");
    let c = compose(&r, Fake::default());
    let current = r.join("opt/government-data/orchestrator/current");
    std::fs::create_dir_all(&current).unwrap();
    assert_eq!(c.manifest("orchestrator").unwrap(), None);
    let yaml = |drain: &str| format!("name: orchestrator\nversion: 2.0.0\n{drain}");
    std::fs::write(current.join("module.yaml"), yaml("")).unwrap();
    assert_eq!(c.manifest("orchestrator").unwrap().unwrap().drain, None);
    let drain = "drain: { path: /internal/drain }\n";
    std::fs::write(current.join("module.yaml"), yaml(drain)).unwrap();
    assert_eq!(
        c.manifest("orchestrator")
            .unwrap()
            .unwrap()
            .drain
            .map(|d| d.path)
            .as_deref(),
        Some("/internal/drain")
    );
    std::fs::write(current.join("module.yaml"), "name: other\nversion: 2.0.0\n").unwrap();
    assert!(c.manifest("orchestrator").is_err());
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn start_writes_the_installed_modules_routes_and_removes_the_others() {
    use crate::host::Compose;
    let r = root("routes");
    let c = compose(&r, Fake::default());
    c.put_version("1.3.0", &modules("1.3.0", 'a'), &[]).unwrap();
    let current = r.join("opt/government-data/lake-rustfs/current");
    std::fs::create_dir_all(&current).unwrap();
    std::fs::write(
        current.join("module.yaml"),
        "name: lake-rustfs\nversion: 1.3.0\nroute: { path: /lake, service: console, port: 9001 }\n",
    )
    .unwrap();
    let routes = r.join("opt/government-data/core/internal");
    std::fs::create_dir_all(&routes).unwrap();
    std::fs::write(routes.join("internal.yml"), "core's").unwrap();
    std::fs::write(routes.join("module-docs.yml"), "removed module").unwrap();
    std::fs::write(
        r.join("opt/government-data/core/.env"),
        "APP_DOMAIN=qd.example.test\n",
    )
    .unwrap();
    c.start().unwrap();
    let text = std::fs::read_to_string(routes.join("module-lake-rustfs.yml")).unwrap();
    assert!(text.contains("http://lake-rustfs-console:9001"), "{text}");
    assert!(
        text.contains("Host(`qd.example.test`)"),
        "the core's domain: {text}"
    );
    assert!(!routes.join("module-docs.yml").exists());
    assert!(routes.join("internal.yml").exists());
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn a_one_shot_service_s_container_that_exited_with_code_0_is_healthy() {
    use crate::host::Compose;
    let r = root("oneshot");
    let current = r.join("opt/government-data/core/current");
    std::fs::create_dir_all(&current).unwrap();
    std::fs::write(
        current.join("module.yaml"),
        "name: core\nversion: 1.3.0\nhealth:\n  services: [api]\n  oneshot: [migrate]\n",
    )
    .unwrap();
    let lake = r#"{"Service":"rustfs","State":"running","Health":""}"#;
    let api = r#"{"Service":"api","State":"running","Health":"","ExitCode":0}"#;
    let healthy = |ps: String| {
        let fake = Fake::default()
            .answer("--project-name core", Ok(ps.as_str()))
            .answer("--project-name lake-rustfs", Ok(lake));
        let c = compose(&r, fake);
        c.put_version("1.3.0", &modules("1.3.0", 'a'), &[]).unwrap();
        c.modules_healthy()
    };
    let exited = |service: &str, code: i64| {
        format!(r#"{{"Service":"{service}","State":"exited","Health":"","ExitCode":{code}}}"#)
    };
    healthy(format!("{api}\n{}", exited("migrate", 0))).unwrap();
    assert_eq!(
        healthy(format!("{api}\n{}", exited("migrate", 2))).unwrap_err(),
        "core/migrate is exited"
    );
    assert_eq!(
        healthy(format!("{api}\n{}", exited("worker", 0))).unwrap_err(),
        "core/worker is exited"
    );
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn every_module_s_env_gets_the_group_of_the_journal_after_docker_s() {
    use std::os::unix::fs::MetadataExt;
    let r = root("journal-gid");
    let c = compose(&r, Fake::default());
    let socket = r.join("var/run/docker.sock");
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    std::fs::write(&socket, "").unwrap();
    let journal = r.join("var/log/journal");
    std::fs::create_dir_all(&journal).unwrap();
    let gid = std::fs::metadata(&journal).unwrap().gid();
    let env = r.join("opt/government-data/core/.env");
    std::fs::create_dir_all(env.parent().unwrap()).unwrap();
    std::fs::write(&env, "QD_JOURNAL_GID=1\nQD_JOURNAL_GIDX=2\n").unwrap();
    c.put_version("1.4.0", &modules("1.4.0", 'a'), &[]).unwrap();
    c.put_version("1.4.0", &modules("1.4.0", 'a'), &[]).unwrap();
    let text = std::fs::read_to_string(&env).unwrap();
    // Another variable that starts with the same name stays.
    let want = format!("QD_JOURNAL_GIDX=2\nQD_DOCKER_GID={gid}\nQD_JOURNAL_GID={gid}\nIMAGE_API=");
    assert!(text.starts_with(&want), "{text}");
    assert_eq!(text.matches("QD_JOURNAL_GID=").count(), 1, "{text}");
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn a_start_recreates_only_the_modules_whose_inputs_changed() {
    use crate::host::Compose;
    let r = root("changed");
    let healthy = concat!(
        r#"{"Service":"api","State":"running","Health":"healthy"}"#,
        "\n",
        r#"{"Service":"rustfs","State":"running","Health":""}"#
    );
    let fake = std::rc::Rc::new(Fake::default().answer(" ps ", Ok(healthy)));
    let mut c = DockerCompose::new(&Paths::under(&r));
    c.runner = Box::new(Shared(fake.clone()));
    let both = order(&["core", "lake-rustfs"]);
    c.put_version("1.3.0", &modules("1.3.0", 'a'), &both)
        .unwrap();
    c.start().unwrap();
    let ups = |fake: &Fake| -> Vec<String> {
        running(fake)
            .into_iter()
            .filter(|l| l.contains(" up "))
            .collect()
    };
    assert_eq!(
        ups(&fake).len(),
        2,
        "first start: nothing kept, both recreated"
    );
    // The same files again: nothing recreated.
    let fake = std::rc::Rc::new(Fake::default().answer(" ps ", Ok(healthy)));
    c.runner = Box::new(Shared(fake.clone()));
    c.start().unwrap();
    assert!(ups(&fake).is_empty(), "{:?}", running(&fake));
    // Only lake-rustfs's images change.
    let mut next = modules("1.3.0", 'a');
    next.insert(
        "lake-rustfs".into(),
        modules("1.4.0", 'b')["lake-rustfs"].clone(),
    );
    Compose::put_version(&c, "1.4.0", &next, &both).unwrap();
    let fake = std::rc::Rc::new(Fake::default().answer(" ps ", Ok(healthy)));
    c.runner = Box::new(Shared(fake.clone()));
    c.start().unwrap();
    assert_eq!(
        ups(&fake),
        ["lake-rustfs up --detach --no-build --remove-orphans --force-recreate --wait --wait-timeout 300"]
    );
    // Its next up fails: going back to 1.3.0 recreates it, and only it.
    let mut again = next.clone();
    again.insert(
        "lake-rustfs".into(),
        modules("1.5.0", 'c')["lake-rustfs"].clone(),
    );
    Compose::put_version(&c, "1.5.0", &again, &both).unwrap();
    let fake = std::rc::Rc::new(
        Fake::default()
            .answer("lake-rustfs/.env up", Err("unhealthy"))
            .answer(" ps ", Ok(healthy)),
    );
    c.runner = Box::new(Shared(fake.clone()));
    assert!(c.start().is_err());
    Compose::put_version(&c, "1.4.0", &next, &both).unwrap();
    let fake = std::rc::Rc::new(Fake::default().answer(" ps ", Ok(healthy)));
    c.runner = Box::new(Shared(fake.clone()));
    c.start().unwrap();
    assert_eq!(ups(&fake).len(), 1);
    assert!(
        ups(&fake)[0].starts_with("lake-rustfs up"),
        "{:?}",
        ups(&fake)
    );
    // Something of an unchanged module down: started again, not recreated.
    let fake = std::rc::Rc::new(Fake::default().answer(
        " ps ",
        Ok(r#"{"Service":"api","State":"exited","Health":""}"#),
    ));
    c.runner = Box::new(Shared(fake.clone()));
    c.start().unwrap();
    let ups = ups(&fake);
    assert_eq!(ups.len(), 2, "{ups:?}");
    assert!(
        ups.iter()
            .all(|l| !l.contains("--force-recreate") && l.contains(" --no-recreate ")),
        "{ups:?}"
    );
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn a_settings_sync_moves_the_kept_fingerprint_so_the_next_start_keeps_the_module() {
    let r = root("follow");
    let c = compose(&r, Fake::default());
    let m = r.join("opt/government-data/observability");
    std::fs::create_dir_all(m.join("1.0.0")).unwrap();
    std::os::unix::fs::symlink("1.0.0", m.join("current")).unwrap();
    std::fs::write(m.join("1.0.0/compose.yml"), "services: {}\n").unwrap();
    std::fs::write(m.join(".env"), "IMAGE_X=r@sha256:1\n").unwrap();
    let created = c.fingerprint("observability").unwrap();
    c.set_started("observability", Some(&created)).unwrap();
    // The mail written after the containers were created, and taken by them.
    let before = c.fingerprint("observability").ok();
    std::fs::write(m.join(".env"), "IMAGE_X=r@sha256:1\nQD_MAIL_HOST=m\n").unwrap();
    c.follow_started("observability", before).unwrap();
    let now = c.fingerprint("observability").unwrap();
    assert_ne!(now, created);
    assert_eq!(c.started().get("observability"), Some(&now));
    // A kept fingerprint that was already another one is left: its change
    // (here a new image) is still to be applied by the next start.
    std::fs::write(m.join(".env"), "IMAGE_X=r@sha256:2\nQD_MAIL_HOST=m\n").unwrap();
    let before = c.fingerprint("observability").ok();
    c.set_started("observability", Some(&now)).unwrap();
    std::fs::write(m.join(".env"), "IMAGE_X=r@sha256:2\nQD_MAIL_HOST=n\n").unwrap();
    c.follow_started("observability", before).unwrap();
    assert_eq!(c.started().get("observability"), Some(&now));
    // No kept fingerprint (never started, or a start cut short): none set.
    c.set_started("observability", None).unwrap();
    let before = c.fingerprint("observability").ok();
    c.follow_started("observability", before).unwrap();
    assert_eq!(c.started().get("observability"), None);
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn an_unchanged_module_started_again_is_recreated_when_its_containers_have_old_names() {
    let r = root("old-names");
    let m = r.join("opt/government-data/observability");
    std::fs::create_dir_all(m.join("1.0.0")).unwrap();
    std::os::unix::fs::symlink("1.0.0", m.join("current")).unwrap();
    std::fs::write(
        m.join("1.0.0/compose.yml"),
        "services:\n  loki: { image: l }\n",
    )
    .unwrap();
    std::fs::write(m.join(".env"), "IMAGE_X=r@sha256:1\n").unwrap();
    std::fs::write(
        m.join("hosts.yml"),
        "services:\n  loki:\n    extra_hosts:\n      - \"qd-lake:10.0.0.31\"\n",
    )
    .unwrap();
    let ran = |made_with: &'static str| {
        std::rc::Rc::new(
            Fake::default()
                .answer(
                    " ps --all --format json",
                    Ok(r#"{"Service":"loki","State":"exited","Health":""}"#),
                )
                .answer("docker ps --all", Ok("aaa111\tloki\n"))
                .answer("{{json .HostConfig.ExtraHosts}}", Ok(made_with)),
        )
    };
    let mut c = compose(&r, Fake::default());
    let f = c.fingerprint("observability").unwrap();
    c.set_started("observability", Some(&f)).unwrap();

    // Made with the lake's old holder: recreated, not only started.
    let fake = ran("[\"qd-lake:10.0.0.11\"]\n");
    c.runner = Box::new(Shared(fake.clone()));
    assert!(c.start_one("observability").unwrap());
    let ups: Vec<String> = fake
        .lines()
        .into_iter()
        .filter(|l| l.contains(" up "))
        .collect();
    assert_eq!(ups.len(), 1, "{ups:?}");
    assert!(ups[0].contains("--force-recreate"), "{ups:?}");

    // Made with the names it has now: started again, as before.
    let fake = ran("[\"qd-lake:10.0.0.31\"]\n");
    c.runner = Box::new(Shared(fake.clone()));
    assert!(!c.start_one("observability").unwrap());
    let ups: Vec<String> = fake
        .lines()
        .into_iter()
        .filter(|l| l.contains(" up "))
        .collect();
    assert_eq!(ups.len(), 1, "{ups:?}");
    assert!(ups[0].contains("--no-recreate"), "{ups:?}");
    std::fs::remove_dir_all(r).unwrap();
}
