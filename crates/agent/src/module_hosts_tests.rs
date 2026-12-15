use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::*;
use crate::command::fake::Fake;
use crate::compose::DockerCompose;
use crate::host::Compose;
use crate::paths::Paths;

const COMPOSE: &str = "services:\n  coordinator: { image: c }\n  \
    lake-proxy: { image: p, network_mode: \"service:coordinator\" }\n  \
    runner: { image: r }\n";

fn host(names: &[&str], address: &str) -> Host {
    Host {
        names: names.iter().map(|n| (*n).to_string()).collect(),
        address: address.into(),
    }
}

#[test]
fn each_name_of_each_machine_goes_on_the_master_s_services_with_their_own_network() {
    let hosts = [
        host(&["lake-1", "admin.lake-1"], "10.0.0.11"),
        host(&["bad name"], "10.0.0.12"),
        host(&["worker-1"], "not an address"),
    ];
    let text = override_text(COMPOSE, &|s| s != "runner", &hosts).unwrap();
    assert_eq!(
        text,
        "services:\n  coordinator:\n    extra_hosts:\n      \
         - \"lake-1:10.0.0.11\"\n      - \"admin.lake-1:10.0.0.11\"\n"
    );
    let none = override_text(COMPOSE, &|_| true, &[]).unwrap();
    assert_eq!(
        none,
        "services:\n  coordinator:\n    extra_hosts: []\n  runner:\n    extra_hosts: []\n"
    );
    let shared_only = override_text(COMPOSE, &|s| s == "lake-proxy", &hosts).unwrap();
    assert_eq!(shared_only, "services: {}\n");
    assert!(override_text("services: [", &|_| true, &hosts).is_err());
}

fn root(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("agent-hosts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(root: &Path, module: &str, manifest: &str, compose: &str) {
    let current = root
        .join("opt/government-data")
        .join(module)
        .join("current");
    std::fs::create_dir_all(&current).unwrap();
    std::fs::write(current.join("module.yaml"), manifest).unwrap();
    std::fs::write(current.join("compose.yml"), compose).unwrap();
}

/// A fake the test keeps a handle on.
struct Shared(Rc<Fake>);
impl crate::command::Runner for Shared {
    fn run(&self, cmd: &crate::command::Cmd) -> Result<String, String> {
        self.0.run(cmd)
    }
}

fn setup(name: &str, fake: Fake) -> (PathBuf, Rc<Fake>, DockerCompose) {
    let r = root(name);
    put(&r, "engine", "name: engine\nversion: 0.1.0\n", COMPOSE);
    put(
        &r,
        "lake",
        "name: lake\nversion: 0.4.0\ntopology:\n  roles:\n    \
         - { name: lake, services: [rustfs], strategy: all }\n",
        "services:\n  rustfs: { image: r }\n",
    );
    let fake = Rc::new(fake);
    let mut c = DockerCompose::new(&Paths::under(&r));
    c.runner = Box::new(Shared(fake.clone()));
    let module = |v: &str| updater::state::Module {
        version: v.into(),
        images: Default::default(),
    };
    let modules = updater::state::Modules::from([
        ("engine".to_string(), module("0.1.0")),
        ("lake".to_string(), module("0.4.0")),
    ]);
    Compose::put_version(&c, "1.3.0", &modules, &[]).unwrap();
    (r, fake, c)
}

const DOCKER_HOSTS: &str = "127.0.0.1\tlocalhost\n::1\tlocalhost ip6-localhost\n\
    10.0.0.11\tlake-1\n172.18.0.4\tabc123\n";

#[test]
fn a_changed_file_writes_the_names_into_the_running_containers_and_recreates_nothing() {
    let r = root("live-files");
    let coordinator = r.join("coordinator-hosts");
    std::fs::write(&coordinator, DOCKER_HOSTS).unwrap();
    let ps = "aaa111\tengine\tcoordinator\nbbb222\tengine\tlake-proxy\nccc333\tother\tx\n";
    let inspect = format!("aaa111ffff\t{}\n", coordinator.display());
    let (r2, fake, mut c) = setup(
        "live",
        Fake::default()
            .answer("docker ps ", Ok(ps))
            .answer("docker inspect ", Ok(&inspect)),
    );
    c.helper = Some("r/tools/busybox@sha256:b0b".into());
    let hosts = [host(&["lake-1"], "10.0.0.11")];

    // The first file: the container already resolves lake-1 as it should
    // (it was created with it): nothing written, nothing brought up.
    assert!(c.sync_hosts(&hosts).unwrap().is_empty());
    let file = r2.join("opt/government-data/engine/hosts.yml");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("- \"lake-1:10.0.0.11\""), "{text}");
    assert!(
        !r2.join("opt/government-data/lake/hosts.yml").exists(),
        "none of it runs here"
    );
    let lines = fake.lines();
    assert!(!lines.iter().any(|l| l.contains(" up ")), "{lines:#?}");
    assert!(
        !lines.iter().any(|l| l.contains("docker run")),
        "{lines:#?}"
    );
    let inspected = lines.iter().find(|l| l.contains("docker inspect")).unwrap();
    assert!(
        inspected.ends_with(" aaa111"),
        "only the coordinator: {inspected}"
    );

    // A worker joined: the file changes, the coordinator's hosts file is
    // written in place by the helper, still nothing recreated.
    let hosts = [
        host(&["lake-1"], "10.0.0.11"),
        host(&["trino-worker-2"], "10.0.0.13"),
    ];
    assert!(c.sync_hosts(&hosts).unwrap().is_empty());
    let lines = fake.lines();
    assert!(!lines.iter().any(|l| l.contains(" up ")), "{lines:#?}");
    let ran = fake.ran.borrow();
    let tee = ran
        .iter()
        .find(|cmd| cmd.line().contains("docker run"))
        .expect("written in place");
    let line = tee.line();
    assert!(
        line.contains(&format!(
            "--mount type=bind,source={},target=/qd-hosts --entrypoint tee r/tools/busybox@sha256:b0b /qd-hosts",
            coordinator.display()
        )),
        "{line}"
    );
    assert!(line.contains("--network none"), "{line}");
    assert!(tee.stdin.is_some());
    drop(ran);
    std::fs::remove_dir_all(r2).unwrap();
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn without_the_helper_a_changed_file_brings_the_running_services_up_with_those_sharing_their_network(
) {
    let (r, fake, c) = setup(
        "fallback",
        Fake::default().answer("--status running", Ok("coordinator\n")),
    );
    let hosts = [host(&["lake-1"], "10.0.0.11")];

    assert!(c.sync_hosts(&hosts).unwrap().is_empty());
    let file = r.join("opt/government-data/engine/hosts.yml");
    let lines = fake.lines();
    let up = lines.iter().find(|l| l.contains(" up ")).unwrap();
    assert!(up.contains(&format!("--file {}", file.display())), "{up}");
    assert!(
        up.ends_with("up --detach --no-build --no-deps coordinator lake-proxy"),
        "never the coordinator without its lake proxy: {up}"
    );

    // A version without the service: the file is not read until written again.
    let current = r.join("opt/government-data/engine/current/compose.yml");
    std::fs::write(&current, "services:\n  runner: { image: r }\n").unwrap();
    assert!(!fits(&r.join("opt/government-data"), "engine"));
    let line = c.compose("engine", &["ps"]).unwrap().line();
    assert!(!line.contains("hosts.yml"), "{line}");
    std::fs::write(&current, COMPOSE).unwrap();
    assert!(fits(&r.join("opt/government-data"), "engine"));

    // Unchanged: nothing brought up (an error to write in place is not a
    // reason to recreate).
    let before = fake.lines().iter().filter(|l| l.contains(" up ")).count();
    let failed = c.sync_hosts(&hosts).unwrap();
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(
        fake.lines().iter().filter(|l| l.contains(" up ")).count(),
        before
    );
    std::fs::remove_dir_all(r).unwrap();
}

fn set(names: &[&str]) -> std::collections::BTreeSet<String> {
    names.iter().map(|n| (*n).to_string()).collect()
}

fn entry(name: &str, address: &str) -> (String, String) {
    (name.into(), address.into())
}

#[test]
fn a_hosts_file_gets_the_names_in_a_block_and_keeps_docker_s_own_lines() {
    // Resolved as wanted already: nothing to write.
    assert_eq!(
        patched(DOCKER_HOSTS, &[entry("lake-1", "10.0.0.11")], &set(&[])),
        None
    );
    // A worker joined.
    let joined = patched(
        DOCKER_HOSTS,
        &[
            entry("lake-1", "10.0.0.11"),
            entry("trino-worker-2", "10.0.0.13"),
        ],
        &set(&["lake-1"]),
    )
    .unwrap();
    assert_eq!(
        joined,
        format!(
            "127.0.0.1\tlocalhost\n::1\tlocalhost ip6-localhost\n172.18.0.4\tabc123\n\
             {BEGIN}\n10.0.0.11\tlake-1\n10.0.0.13\ttrino-worker-2\n{END}\n"
        )
    );
    assert_eq!(
        patched(
            &joined,
            &[
                entry("lake-1", "10.0.0.11"),
                entry("trino-worker-2", "10.0.0.13")
            ],
            &set(&[])
        ),
        None,
        "written once"
    );
    // Retired: the block's names are taken out though no longer named.
    let retired = patched(&joined, &[entry("lake-1", "10.0.0.11")], &set(&[])).unwrap();
    assert!(!retired.contains("trino-worker-2"), "{retired}");
    assert!(retired.contains("172.18.0.4\tabc123\n"), "{retired}");
    // A name of the file before (a line Docker wrote at creation) goes too.
    let gone = patched(DOCKER_HOSTS, &[], &set(&["lake-1"])).unwrap();
    assert_eq!(
        gone,
        "127.0.0.1\tlocalhost\n::1\tlocalhost ip6-localhost\n172.18.0.4\tabc123\n"
    );
    // Moved: another address for the same name.
    let moved = patched(DOCKER_HOSTS, &[entry("lake-1", "10.0.0.21")], &set(&[])).unwrap();
    assert!(
        moved.contains("10.0.0.21\tlake-1") && !moved.contains("10.0.0.11"),
        "{moved}"
    );
}

#[test]
fn the_names_of_an_override_are_read_back_and_shared_network_services_found() {
    let text = override_text(
        COMPOSE,
        &|_| true,
        &[host(&["Lake-1", "a.lake-1"], "10.0.0.11")],
    )
    .unwrap();
    assert_eq!(names_in(&text), set(&["lake-1", "a.lake-1"]));
    assert!(names_in("services: {}\n").is_empty());
    assert!(names_in("not yaml: [").is_empty());
    assert_eq!(
        sharing(COMPOSE, &["coordinator"]).unwrap(),
        vec!["lake-proxy"]
    );
    assert!(sharing(COMPOSE, &["runner"]).unwrap().is_empty());
    // Trino's contract since orchestrator 5a519a3: the proxy also depends
    // on its Trino with `restart: true`.
    let trino = "services:\n  coordinator: { image: c }\n  lake-proxy:\n    image: p\n    \
        depends_on: { coordinator: { condition: service_started, restart: true } }\n  \
        rules: { image: r, depends_on: [coordinator] }\n";
    assert_eq!(
        sharing(trino, &["coordinator"]).unwrap(),
        vec!["lake-proxy"]
    );
    assert!(sharing(trino, &["coordinator", "lake-proxy"])
        .unwrap()
        .is_empty());
}

#[test]
fn changed_names_with_a_container_not_running_have_the_module_recreated_at_its_next_start() {
    let (r, _fake, mut c) = setup(
        "stopped",
        // The coordinator runs, the runner was stopped (going back stops
        // every module before it starts them again).
        Fake::default()
            .answer("docker ps ", Ok("aaa111\tengine\tcoordinator\n"))
            .answer("docker inspect ", Err("no such container")),
    );
    c.helper = Some("r/tools/busybox@sha256:b0b".into());
    let started = c.record.with_file_name("started.json");
    std::fs::write(&started, r#"{"engine":"f1","lake":"f2"}"#).unwrap();

    // The lake moved to its copy: engine's names changed.
    let _ = c.sync_hosts(&[host(&["qd-lake"], "10.0.0.13")]).unwrap();
    let kept: std::collections::BTreeMap<String, String> =
        serde_json::from_slice(&std::fs::read(&started).unwrap()).unwrap();
    assert!(!kept.contains_key("engine"), "{kept:?}");
    assert_eq!(kept.get("lake").map(String::as_str), Some("f2"));

    // Unchanged names: nothing forgotten.
    std::fs::write(&started, r#"{"engine":"f1"}"#).unwrap();
    let _ = c.sync_hosts(&[host(&["qd-lake"], "10.0.0.13")]).unwrap();
    assert!(std::fs::read_to_string(&started)
        .unwrap()
        .contains("engine"));
    std::fs::remove_dir_all(r).unwrap();
}

#[test]
fn an_extra_host_reads_the_same_whichever_way_docker_keeps_it() {
    assert_eq!(pair("Lake-1:10.0.0.11"), "lake-1:10.0.0.11");
    assert_eq!(pair("lake-1=10.0.0.11"), "lake-1:10.0.0.11");
    let text = "services:\n  coordinator:\n    extra_hosts:\n      - \"lake-1:10.0.0.11\"\n  \
        runner:\n    extra_hosts: []\n";
    assert_eq!(
        pairs_in(text).into_iter().collect::<Vec<_>>(),
        ["lake-1:10.0.0.11"]
    );
    assert!(pairs_in("services: [").is_empty());
}

/// A container made before the lake moved, which Docker keeps starting
/// again (each start takes back the names it was created with).
fn restarting_on(made_with: &'static str) -> Fake {
    Fake::default()
        .answer("status=restarting", Ok("aaa111\n"))
        .answer(
            "docker ps --all",
            Ok("aaa111\tcoordinator\nbbb222\tlake-proxy\n"),
        )
        .answer("{{json .HostConfig.ExtraHosts}}", Ok(made_with))
}

#[test]
fn a_container_restarting_on_old_names_is_recreated_and_one_on_the_current_ones_is_not() {
    let hosts = [host(&["qd-lake", "lake-p1"], "10.0.0.31")];
    let (r, fake, mut c) = setup(
        "restart-old",
        restarting_on("[\"qd-lake:10.0.0.11\",\"lake-1:10.0.0.11\"]\n"),
    );
    c.helper = Some("r/tools/busybox@sha256:b0b".into());
    assert!(c.sync_hosts(&hosts).unwrap().is_empty());
    assert!(c.made_with_old_names("engine"));
    let lines = fake.lines();
    let inspected = lines
        .iter()
        .find(|l| l.contains("{{json .HostConfig.ExtraHosts}}"))
        .unwrap();
    assert!(
        inspected.ends_with(" aaa111"),
        "the coordinator only: {inspected}"
    );
    let up = lines
        .iter()
        .find(|l| l.contains(" up "))
        .expect("recreated");
    assert!(up.contains("--force-recreate"), "{up}");
    std::fs::remove_dir_all(r).unwrap();

    // Made with the names it has now (Docker's `=` form): left to Docker.
    let (r, fake, mut c) = setup(
        "restart-new",
        restarting_on("[\"qd-lake=10.0.0.31\",\"lake-p1:10.0.0.31\"]\n"),
    );
    c.helper = Some("r/tools/busybox@sha256:b0b".into());
    assert!(c.sync_hosts(&hosts).unwrap().is_empty());
    assert!(!c.made_with_old_names("engine"));
    assert!(
        !fake.lines().iter().any(|l| l.contains(" up ")),
        "{:#?}",
        fake.lines()
    );
    std::fs::remove_dir_all(r).unwrap();
}
