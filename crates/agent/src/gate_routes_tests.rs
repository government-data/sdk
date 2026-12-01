use std::cell::Cell;
use std::path::PathBuf;

use module_manifest::Manifest;

use super::*;

fn root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("qs-gate-routes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const LAKE: &str = "route: { path: /rustfs, service: gate, port: 443, via: gate }\n\
                    topology:\n  roles:\n    - name: lake\n      services: [rustfs, gate]\n      \
                    strategy: all\n    - name: lake-replica\n      services: [rustfs, gate]\n      \
                    strategy: all\n";

fn lake() -> Manifest {
    Manifest::parse(&format!("name: lake-rustfs\nversion: 0.6.0\n{LAKE}")).unwrap()
}

fn site() -> Result<Site, String> {
    Site::parse("APP_DOMAIN=qd.example.test\nQD_TLS_MODE=file\n")
}

fn gates(name: &str, address: &str) -> Gates {
    let mut g = Gates::default();
    let gate = Gate {
        name: name.into(),
        address: address.into(),
    };
    g.roles.insert("lake".into(), gate);
    g
}

#[test]
fn a_gate_route_reaches_the_machine_by_address_and_verifies_its_name() {
    let m = lake();
    let text = render(
        "lake-rustfs",
        m.route.as_ref().unwrap(),
        &gates("lake-1", "10.0.1.11").roles["lake"],
        &site().unwrap(),
    )
    .unwrap();
    for line in [
        "    module-lake-rustfs:",
        "      rule: \"Host(`qd.example.test`) && (Path(`/rustfs`) || PathPrefix(`/rustfs/`))\"",
        "        certResolver: \"\"",
        "      middlewares: [module-chain@file]",
        "        serversTransport: module-lake-rustfs-gate",
        "          - url: \"https://10.0.1.11:443\"",
        "    module-lake-rustfs-gate:",
        "      serverName: \"lake-1\"",
        "        - /etc/traefik/dynamic/machines-ca.crt",
        "        - certFile: /etc/traefik/dynamic/app-machine.pem",
        "          keyFile: /etc/traefik/dynamic/app-machine.pem",
    ] {
        assert!(text.lines().any(|l| l == line), "{line}\n---\n{text}");
    }
    assert!(!text.contains("internal"), "no internal router: {text}");
    assert!(!text.contains("{{"), "no value left to Traefik: {text}");
    let v6 = render(
        "lake-rustfs",
        m.route.as_ref().unwrap(),
        &gates("lake-1", "fd00::b").roles["lake"],
        &site().unwrap(),
    )
    .unwrap();
    assert!(v6.contains("https://[fd00::b]:443"), "{v6}");
}

#[test]
fn a_name_or_address_that_cannot_be_written_gives_no_route() {
    let m = lake();
    let route = m.route.as_ref().unwrap();
    for (name, address) in [
        ("lake-1", "lake-1"),
        ("lake 1", "10.0.1.11"),
        ("", "10.0.1.11"),
        ("a\"b", "10.0.1.11"),
    ] {
        let g = gates(name, address);
        assert_eq!(
            render("lake-rustfs", route, &g.roles["lake"], &site().unwrap()),
            None,
            "{name} {address}"
        );
    }
}

#[test]
fn sync_writes_the_route_once_the_core_names_a_machine_and_removes_it_after() {
    let dir = root("sync");
    let installed = vec![
        ("lake-rustfs".to_string(), Some(lake())),
        (
            "docs".to_string(),
            Manifest::parse(
                "name: docs\nversion: 1.0.0\nroute: { path: /docs, service: web, port: 8080 }\n",
            )
            .ok(),
        ),
    ];
    let asked = Cell::new(0);
    let none = |_: &str| -> Result<Gates, String> {
        asked.set(asked.get() + 1);
        Ok(Gates::default())
    };
    assert!(sync(&dir, &installed, &none, &site()).is_empty());
    assert_eq!(asked.get(), 1, "only the module via the gate is asked for");
    assert!(!dir.join("module-lake-rustfs.yml").exists());
    let one = |m: &str| -> Result<Gates, String> {
        assert_eq!(m, "lake-rustfs");
        Ok(gates("lake-1", "10.0.1.11"))
    };
    assert!(sync(&dir, &installed, &one, &site()).is_empty());
    let text = std::fs::read_to_string(dir.join("module-lake-rustfs.yml")).unwrap();
    assert!(text.contains("https://10.0.1.11:443"));
    assert!(
        !dir.join("module-docs.yml").exists(),
        "the others are routes::sync's"
    );
    // The core does not answer: the route stays as it was.
    let down = |_: &str| -> Result<Gates, String> { Err("quality-data does not answer".into()) };
    let failed = sync(&dir, &installed, &down, &site());
    assert_eq!(
        failed,
        [(
            "lake-rustfs".to_string(),
            "quality-data does not answer".to_string()
        )]
    );
    assert!(dir.join("module-lake-rustfs.yml").exists());
    // The machine retired: the core names none, the route goes.
    assert!(sync(&dir, &installed, &none, &site()).is_empty());
    assert!(!dir.join("module-lake-rustfs.yml").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn routes_sync_keeps_a_gate_route_s_file() {
    let dir = root("keep");
    std::fs::write(dir.join("module-lake-rustfs.yml"), "gate's").unwrap();
    crate::routes::sync(&dir, &[("lake-rustfs".to_string(), Some(lake()))], &site()).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("module-lake-rustfs.yml")).unwrap(),
        "gate's"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_gate_route_with_s3_also_takes_the_signed_requests_on_any_path() {
    let m = Manifest::parse(&format!(
        "name: lake-rustfs\nversion: 0.6.0\n{}",
        LAKE.replace("via: gate }", "via: gate, s3: true }")
    ))
    .unwrap();
    let route = m.route.as_ref().unwrap();
    let text = render(
        "lake-rustfs",
        route,
        &gates("lake-1", "10.0.1.11").roles["lake"],
        &site().unwrap(),
    )
    .unwrap();
    for line in [
        "    module-lake-rustfs-s3:",
        "      rule: \"Host(`qd.example.test`) && (HeaderRegexp(`Authorization`, `^AWS4-HMAC-SHA256 `) || QueryRegexp(`X-Amz-Algorithm`, `^AWS4-HMAC-SHA256$`))\"",
        "      priority: 100",
    ] {
        assert!(text.lines().any(|l| l == line), "{line}\n---\n{text}");
    }
    let s3 = text.split("module-lake-rustfs-s3:").nth(1).unwrap();
    let s3 = s3.split("  services:").next().unwrap();
    assert!(s3.contains("service: module-lake-rustfs\n"), "{s3}");
    assert!(!s3.contains("middlewares"), "no browser chain on S3: {s3}");
    let plain = render(
        "lake-rustfs",
        &lake().route.unwrap(),
        &gates("lake-1", "10.0.1.11").roles["lake"],
        &site().unwrap(),
    )
    .unwrap();
    assert!(!plain.contains("-s3:"), "{plain}");
}
