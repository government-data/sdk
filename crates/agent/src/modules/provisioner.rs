//! The [`Provision`] of an installation (decision 0009): the secrets
//! adapter, the PostgreSQL adapter, government-data's `updater/v1` and the
//! module's progress file.

/// How often, and how many times, `module add` asks for the lake's values
/// while no lake machine is approved: ten minutes in all; `install` waits
/// longer ([`wait_for_lake_up_to`]). A line says it every
/// [`LAKE_WAIT_SAY_EVERY`] tries.
const LAKE_WAIT_EVERY: std::time::Duration = std::time::Duration::from_secs(20);
const LAKE_WAIT_TIMES: u32 = 30;
const LAKE_WAIT_SAY_EVERY: u32 = 6;

/// The tries for the lake's values in this process (0: [`LAKE_WAIT_TIMES`]).
static LAKE_WAIT_TRIES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Wait up to `d` for a lake machine to be approved, in this process
/// (`install`: a person joins it meanwhile).
pub fn wait_for_lake_up_to(d: std::time::Duration) {
    let tries = u32::try_from(d.as_secs() / LAKE_WAIT_EVERY.as_secs()).unwrap_or(u32::MAX);
    LAKE_WAIT_TRIES.store(tries.max(1), std::sync::atomic::Ordering::Relaxed);
}

fn lake_wait_tries() -> u32 {
    match LAKE_WAIT_TRIES.load(std::sync::atomic::Ordering::Relaxed) {
        0 => LAKE_WAIT_TIMES,
        n => n,
    }
}

/// Minutes, rounded down.
fn minutes(tries: u32) -> u64 {
    (LAKE_WAIT_EVERY * tries).as_secs() / 60
}

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use super::provision::{Progress, Provision};
use crate::api::modules::{AuditEvent, Clients, ClientsAnswer, Outbox};
use crate::api::UpdaterApi;
use crate::host::{Api, Features};
use crate::machine_copies::MachineCopies;
use crate::module_secrets::{ModuleSecrets, Secret};
use crate::paths::Paths;
use crate::postgres::Postgres;
use module_manifest::SecretContent;

/// The installation's adapters for what a module gets.
pub struct Provisioner {
    paths: Paths,
    secrets: ModuleSecrets,
    postgres: Postgres,
    data: crate::module_data::ModuleData,
    /// government-data's `updater/v1` (none: the settings name no API).
    api: Option<UpdaterApi>,
    outbox: Outbox,
}

impl std::fmt::Debug for Provisioner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Provisioner")
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

impl Provisioner {
    /// At `paths`, with `api` (none: every call of the core fails) and the
    /// agent's helper image for the PostgreSQL adapter.
    pub fn new(paths: &Paths, api: Option<UpdaterApi>, helper: &str) -> Self {
        Self {
            paths: paths.clone(),
            secrets: ModuleSecrets::new(paths),
            postgres: Postgres::new(paths, helper),
            data: crate::module_data::ModuleData::new(paths, helper),
            api,
            outbox: Outbox::new(paths),
        }
    }

    fn api(&self) -> Result<&UpdaterApi, String> {
        self.api.as_ref().ok_or_else(|| {
            format!(
                "{}: no [api] url, government-data's updater/v1",
                self.paths.config_file().display()
            )
        })
    }
}

impl Provisioner {
    /// The core's machine directory (`QD_MACHINE_DIR` of its `.env`): the
    /// source of every module's copy.
    pub fn machine_source(&self) -> Result<PathBuf, String> {
        self.core_env("QD_MACHINE_DIR").map(PathBuf::from)
    }

    /// The last non-empty `key` of the core's `.env`.
    fn core_env(&self, key: &str) -> Result<String, String> {
        let env = self.paths.install_dir().join("core/.env");
        let text = std::fs::read_to_string(&env).map_err(|e| format!("{}: {e}", env.display()))?;
        let prefix = format!("{key}=");
        text.lines()
            .filter_map(|l| l.trim().strip_prefix(prefix.as_str()))
            .map(|v| v.trim().trim_matches('"').to_string())
            .rfind(|v| !v.is_empty())
            .ok_or_else(|| format!("{}: no {key}", env.display()))
    }
}

impl Provision for Provisioner {
    fn features(&self) -> Result<Features, String> {
        self.api()?.features()
    }
    fn progress(&self, module: &str) -> Result<Option<Progress>, String> {
        let path = self.paths.module_progress(module);
        match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
    /// Written whole: a temporary file, synced, renamed.
    fn save_progress(&self, module: &str, progress: &Progress) -> Result<(), String> {
        let path = self.paths.module_progress(module);
        let tmp = path.with_extension("partial");
        let json = serde_json::to_vec_pretty(progress).map_err(|e| e.to_string())?;
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let _ = std::fs::remove_file(&tmp);
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(&json)?;
            f.sync_all()?;
            std::fs::rename(&tmp, &path)
        };
        write().map_err(|e| format!("{}: {e}", path.display()))
    }
    fn clear_progress(&self, module: &str) -> Result<(), String> {
        let path = self.paths.module_progress(module);
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("{}: {e}", path.display()))
            }
            _ => Ok(()),
        }
    }
    fn secrets_dir(&self, module: &str) -> PathBuf {
        self.secrets.dir(module)
    }
    fn ensure_secret(
        &self,
        module: &str,
        name: &str,
        content: SecretContent,
        uid: u32,
    ) -> Result<(), String> {
        self.secrets.ensure(module, name, content, uid).map(|_| ())
    }
    fn secret(&self, module: &str, name: &str) -> Result<Secret, String> {
        self.secrets.read(module, name)
    }
    fn stage_next(&self, module: &str, name: &str, bytes: u32) -> Result<(), String> {
        self.secrets.stage_next(module, name, bytes)
    }
    fn read_next(&self, module: &str, name: &str) -> Result<Option<Secret>, String> {
        self.secrets.read_next(module, name)
    }
    fn promote_next(&self, module: &str, name: &str, uid: u32) -> Result<(), String> {
        self.secrets.promote_next(module, name, uid)
    }
    fn write_env(&self, module: &str, vars: &[(&str, String)]) -> Result<(), String> {
        self.secrets.write_env(module, vars)
    }
    fn copy_ca(&self, module: &str) -> Result<PathBuf, String> {
        self.secrets.copy_ca(module)
    }
    /// The core's web certificate (`certs/local.crt`, `QD_TLS_MODE=file`)
    /// issued by the installation's CA (`ca/ca.crt`): its issuer is the
    /// CA's subject. With ACME, or a certificate of another issuer, no.
    fn web_signed_by_ca(&self) -> Result<bool, String> {
        use x509_cert::der::DecodePem;
        if self.core_env("QD_TLS_MODE").unwrap_or_default() == "acme" {
            return Ok(false);
        }
        let core = self.paths.install_dir().join("core");
        let read = |f: &str| std::fs::read_to_string(core.join(f)).ok();
        let (Some(web), Some(ca)) = (read("certs/local.crt"), read("ca/ca.crt")) else {
            return Ok(false);
        };
        let parse = |pem: &str| x509_cert::Certificate::from_pem(pem.as_bytes()).ok();
        let (Some(web), Some(ca)) = (parse(&web), parse(&ca)) else {
            return Ok(false);
        };
        Ok(web.tbs_certificate.issuer == ca.tbs_certificate.subject
            && web.tbs_certificate.subject != ca.tbs_certificate.subject)
    }
    /// `POSTGRES_SERVER_NAME` of the core's `.env`: the alias PostgreSQL
    /// has on `data-quality-db`, and the name in its certificate.
    fn database_host(&self) -> Result<String, String> {
        self.core_env("POSTGRES_SERVER_NAME")
    }
    /// From the core's `.env`, which the installer wrote: its
    /// `INTERNAL_DOMAIN` (the master's machine name).
    fn core_values(&self) -> Result<Vec<(&'static str, String)>, String> {
        let name = self.core_env("INTERNAL_DOMAIN")?;
        Ok(vec![
            ("QD_CORE_NAME", name.clone()),
            ("QD_CORE_URL", format!("https://{name}/api")),
        ])
    }
    /// From the core's `QD_MACHINE_DIR` into the module's `machine/`.
    fn machine_files(&self, module: &str, uid: u32) -> Result<PathBuf, String> {
        let copies = MachineCopies::new(&self.paths);
        copies.copy(&self.machine_source()?, module, uid)?;
        Ok(copies.dir(module))
    }
    fn create_database(&self, role: &str, password: &Secret, dbs: &[String]) -> Result<(), String> {
        self.postgres.create_module(role, password, dbs)
    }
    fn database_login(&self, role: &str, login: bool) -> Result<(), String> {
        self.postgres.module_login(role, login)
    }
    fn put_clients(&self, module: &str, clients: &Clients) -> Result<ClientsAnswer, String> {
        self.api()?.put_clients(module, clients)
    }
    fn disable_clients(&self, module: &str) -> Result<(), String> {
        self.api()?.disable_clients(module)
    }
    /// Asked again, every [`LAKE_WAIT_EVERY`] and [`LAKE_WAIT_TIMES`] times
    /// at most, while the lake is `unavailable`: a lake machine just
    /// approved starts its services within a minute or two of it. The
    /// master's modules take the other machines' names first and before
    /// each new try: the core reaches a lake on DRBD by its stable name
    /// (`qd-lake`, core decision 0109), which only those names resolve, and
    /// the lake's first DRBD report may come while this waits.
    fn put_lake_stores(
        &self,
        module: &str,
        stores: &std::collections::BTreeMap<String, super::lake::StoreKeys>,
    ) -> Result<Vec<super::lake::StoreAnswer>, String> {
        let api = self.api()?;
        crate::service::sync_module_hosts(&self.paths);
        let mut answers = api.put_lake_stores(module, stores)?;
        for _ in 1..LAKE_WAIT_TIMES {
            let unavailable = answers.iter().any(|a| {
                a.state == "failed"
                    && a.detail
                        .as_deref()
                        .is_some_and(|d| d.starts_with("unavailable"))
            });
            if !unavailable {
                break;
            }
            tracing::info!(%module, "the lake does not answer yet: its stores asked again");
            crate::progress!("{module}: the lake machine is starting; asked again");
            std::thread::sleep(LAKE_WAIT_EVERY);
            crate::service::sync_module_hosts(&self.paths);
            answers = api.put_lake_stores(module, stores)?;
        }
        Ok(answers)
    }
    /// Asked every [`LAKE_WAIT_EVERY`], [`LAKE_WAIT_TIMES`] times at most,
    /// while no lake machine is approved. Once given, the master's modules
    /// take the other machines' names again: the values may name the lake's
    /// stable name (`qd-lake`, core decision 0109), which the core lists
    /// among those names from the lake's first DRBD report on, and a module
    /// with no store of its own (engine-trino) would otherwise start with
    /// names written before that report and never reach the lake (seen on a
    /// clean VM cycle: superset-init's Trino reads 502, the install stopped).
    fn lake_values(&self) -> Result<Option<std::collections::BTreeMap<String, String>>, String> {
        let api = self.api()?;
        let tries = lake_wait_tries();
        for i in 0..tries {
            if let Some(values) = api.lake_values()? {
                crate::service::sync_module_hosts(&self.paths);
                if i > 0 {
                    crate::progress!("a lake machine is approved: the install goes on");
                }
                return Ok(Some(values));
            }
            if i == 0 {
                tracing::info!(
                    "waiting for a lake machine to be approved (up to {} minutes): join a lake \
                     machine in Settings → Machines and approve it; this goes on by itself",
                    minutes(tries)
                );
                crate::progress!(
                    "waiting for a lake machine to be approved (up to {} minutes; Ctrl-C is safe: \
                     run the install again to go on)",
                    minutes(tries)
                );
            } else if i % LAKE_WAIT_SAY_EVERY == 0 {
                crate::progress!(
                    "still waiting for a lake machine: {} of {} minutes",
                    minutes(i),
                    minutes(tries)
                );
            }
            std::thread::sleep(LAKE_WAIT_EVERY);
        }
        Ok(None)
    }
    fn audit_required(&self, event: &AuditEvent) -> Result<(), String> {
        self.api()?.audit(event)
    }
    fn purge_backup(
        &self,
        m: &module_manifest::Manifest,
        warnings: &mut Vec<String>,
    ) -> Result<PathBuf, String> {
        super::purge_files::back_up(&self.paths, &self.postgres, &self.data, m, warnings)
    }
    fn delete_module(&self, module: &str) -> Result<(), String> {
        self.api()?.delete_module(module)
    }
    fn removal_refusals(
        &self,
        module: &str,
    ) -> Result<Vec<crate::api::modules::RemovalRefusal>, String> {
        self.api()?.removal_refusals(module)
    }
    fn approved_machines(&self) -> Result<Option<Vec<(String, String)>>, String> {
        let api = self.api()?;
        if !api.features()?.has(Features::ROLE_ROLLOUT) {
            return Ok(None);
        }
        Ok(Some(
            api.rollout()?
                .into_iter()
                .filter(|m| m.required)
                .map(|m| (m.name, m.role))
                .collect(),
        ))
    }
    fn drop_database(&self, role: &str, databases: &[String]) -> Result<(), String> {
        self.postgres.drop_module(role, databases)
    }
    fn purge_files(&self, module: &str) -> Result<(), String> {
        super::purge_files::remove(&self.paths, &self.postgres, module)
    }
    /// Sent, or kept in the outbox (a warning, never a failure).
    fn audit(&self, event: &AuditEvent) {
        let kept = match self.api() {
            Ok(api) => self.outbox.send(api, event),
            Err(_) => self.outbox.keep(event),
        };
        if let Err(err) = kept {
            tracing::warn!(event = %event.event, "the audit event was lost: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provisioner(name: &str) -> (Provisioner, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("agent-provisioner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        (Provisioner::new(&Paths::under(&root), None, "unused"), root)
    }

    #[test]
    fn the_progress_file_is_written_whole_read_and_cleared() {
        let (p, root) = provisioner("progress");
        assert_eq!(p.progress("bi").unwrap(), None);
        let progress = Progress {
            operation: "adding".into(),
            version: "1.0.0".into(),
            step: "clients".into(),
        };
        p.save_progress("bi", &progress).unwrap();
        assert_eq!(p.progress("bi").unwrap(), Some(progress));
        let file = root.join("var/lib/government-data/updater/modules/bi.json");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        p.clear_progress("bi").unwrap();
        p.clear_progress("bi").unwrap();
        assert_eq!(p.progress("bi").unwrap(), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_web_certificate_is_the_cas_only_when_the_ca_issued_it() {
        use rcgen::{
            BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair,
        };
        let (p, root) = provisioner("webca");
        let core = root.join("opt/government-data/core");
        std::fs::create_dir_all(core.join("certs")).unwrap();
        std::fs::create_dir_all(core.join("ca")).unwrap();
        std::fs::write(core.join(".env"), "QD_TLS_MODE=file\n").unwrap();
        let ca_key = KeyPair::generate().unwrap();
        let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "inst CA");
        ca.distinguished_name = dn;
        let ca_cert = ca.self_signed(&ca_key).unwrap();
        std::fs::write(core.join("ca/ca.crt"), ca_cert.pem()).unwrap();
        // Self-signed (install.sh's first one): not the CA's.
        let own_key = KeyPair::generate().unwrap();
        let own = CertificateParams::new(vec!["qd.test".into()])
            .unwrap()
            .self_signed(&own_key)
            .unwrap();
        std::fs::write(core.join("certs/local.crt"), own.pem()).unwrap();
        assert!(!p.web_signed_by_ca().unwrap());
        // The CA's.
        let issuer = rcgen::Issuer::new(ca, ca_key);
        let leaf_key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["qd.test".into()])
            .unwrap()
            .signed_by(&leaf_key, &issuer)
            .unwrap();
        std::fs::write(core.join("certs/local.crt"), leaf.pem()).unwrap();
        assert!(p.web_signed_by_ca().unwrap());
        // ACME's: never.
        std::fs::write(core.join(".env"), "QD_TLS_MODE=acme\n").unwrap();
        assert!(!p.web_signed_by_ca().unwrap());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_database_host_is_the_cores_server_name_and_without_an_api_the_core_fails() {
        let (p, root) = provisioner("host");
        let env = root.join("opt/government-data/core/.env");
        std::fs::create_dir_all(env.parent().unwrap()).unwrap();
        std::fs::write(
            &env,
            "POSTGRES_DB=government_data\nPOSTGRES_SERVER_NAME=app.qs-test.internal\n",
        )
        .unwrap();
        assert_eq!(p.database_host().unwrap(), "app.qs-test.internal");
        assert!(p.core_values().unwrap_err().contains("no INTERNAL_DOMAIN"));
        std::fs::write(
            &env,
            "INTERNAL_DOMAIN=qd-master\nQD_MACHINE_DIR=/opt/government-data/core/machine\n",
        )
        .unwrap();
        assert_eq!(
            p.core_values().unwrap(),
            [
                ("QD_CORE_NAME", "qd-master".to_string()),
                ("QD_CORE_URL", "https://qd-master/api".to_string()),
            ]
        );
        assert_eq!(
            p.machine_source().unwrap(),
            PathBuf::from("/opt/government-data/core/machine")
        );
        std::fs::write(&env, "POSTGRES_SERVER_NAME=\n").unwrap();
        assert!(p
            .database_host()
            .unwrap_err()
            .contains("no POSTGRES_SERVER_NAME"));
        assert!(p.features().unwrap_err().contains("no [api] url"));
        // Without an API an audit event waits in the outbox.
        p.audit(&super::super::provision::event(
            "ModuleAdded",
            "bi",
            "1.0.0",
            None,
        ));
        assert!(root
            .join("var/lib/government-data/updater/audit-outbox.jsonl")
            .exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
