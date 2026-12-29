//! Orders from Settings → Entity configuration (core decision 0114), taken
//! at the service's round when the core has `config-orders`: a release
//! uploaded in the browser, verified here as `qd config apply` verifies
//! one (its `SHA256SUMS` line, its repository, its platform) and sent to
//! be loaded in stages; or a seed of the applied release, with the
//! passwords typed in the page (held only in the core's memory until taken
//! here, never written, never logged).

use base64::Engine as _;

use super::seed::{parse, SeedArgs};
use super::state::{ConfigPhase, Current};
use crate::api::config_orders::{ConfigOrder, OrderOutcome, Passwords, SeedOrder};

/// The largest archive taken from the page.
pub const MAX_ARCHIVE: usize = 32 * 1024 * 1024;

/// What carrying out an order needs.
pub trait OrderHost {
    /// The release applied to be staged: where it stopped.
    fn stage(&self, bytes: &[u8], sha256: &str, operator: &str) -> Result<Current, String>;
    /// The seed run: its outcome and the kit's lines (masked).
    fn seed(
        &self,
        args: &SeedArgs,
        passwords: &Passwords,
    ) -> (Result<Vec<String>, String>, Vec<String>);
}

fn failed(detail: impl Into<String>, version: Option<String>) -> OrderOutcome {
    OrderOutcome {
        ok: false,
        version,
        detail: detail.into(),
        lines: Vec::new(),
    }
}

/// An order carried out; what to tell the core.
pub fn carry_out(host: &dyn OrderHost, order: &ConfigOrder) -> OrderOutcome {
    match order.kind.as_str() {
        "upload" => upload(host, order),
        "seed" => match (&order.seed, &order.passwords) {
            (Some(s), Some(p)) => seed(host, s, p),
            (Some(_), None) => failed("the seed's passwords were not handed", None),
            _ => failed("a seed order without its options", None),
        },
        other => failed(format!("unknown order kind {other:?}"), None),
    }
}

/// The archive's name as the page gave it: a plain file name.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name.ends_with(".tar.gz")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn upload(host: &dyn OrderHost, order: &ConfigOrder) -> OrderOutcome {
    let (Some(name), Some(archive), Some(sums)) = (&order.name, &order.archive, &order.sums) else {
        return failed(
            "an upload needs the archive, its name and its SHA256SUMS",
            None,
        );
    };
    if !plain_name(name) {
        return failed(format!("{name:?} is not a release archive's name"), None);
    }
    if archive.len() > MAX_ARCHIVE / 3 * 4 + 4 {
        return failed("the archive is larger than 32 MiB", None);
    }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(archive) {
        Ok(b) => b,
        Err(e) => return failed(format!("the archive does not read: {e}"), None),
    };
    let sha256 = match config_model::sums::sum_for(sums, name) {
        Ok(s) => s,
        Err(e) => return failed(format!("SHA256SUMS: {e}"), None),
    };
    match host.stage(&bytes, &sha256, &order.by) {
        Ok(c) if c.phase == ConfigPhase::Staged => OrderOutcome {
            ok: true,
            version: Some(c.version.clone()),
            detail: String::new(),
            lines: super::cli::phase(&c),
        },
        Ok(c) => OrderOutcome {
            ok: false,
            version: Some(c.version.clone()),
            detail: if c.detail.is_empty() {
                format!(
                    "release {} is {} here: it was received whole (qd config apply); a \
                     release is never replaced, a fix is a new version",
                    c.version,
                    c.phase.name()
                )
            } else {
                c.detail.clone()
            },
            lines: super::cli::phase(&c),
        },
        Err(e) => failed(e, None),
    }
}

/// The seed's options as `qd config seed` takes them, checked the same way.
pub fn seed_args(s: &SeedOrder) -> Result<SeedArgs, String> {
    let mut argv = vec!["--server".to_string(), s.server.clone()];
    let mut put = |flag: &str, v: Option<String>| {
        if let Some(v) = v.filter(|v| !v.is_empty()) {
            argv.push(flag.into());
            argv.push(v);
        }
    };
    put("--port", s.port.map(|p| p.to_string()));
    put("--sql-user", s.sql_user.clone());
    put("--reader", s.reader.clone());
    put("--source", s.source.clone());
    put("--until", s.until.map(|n| n.to_string()));
    put("--to", s.to.map(|n| n.to_string()));
    for (on, flag) in [
        (s.undo, "--undo"),
        (s.rebuild, "--rebuild"),
        (s.dry_run, "--dry-run"),
        (true, "--yes"),
    ] {
        if on {
            argv.push(flag.into());
        }
    }
    parse(&argv)
}

fn seed(host: &dyn OrderHost, s: &SeedOrder, p: &Passwords) -> OrderOutcome {
    let args = match seed_args(s) {
        Ok(a) => a,
        Err(e) => return failed(e, None),
    };
    let (done, said) = host.seed(&args, p);
    match done {
        Ok(lines) => OrderOutcome {
            ok: true,
            version: None,
            detail: String::new(),
            lines: said.into_iter().chain(lines).collect(),
        },
        Err(e) => OrderOutcome {
            ok: false,
            version: None,
            detail: e.replace("what it said is above", "what it said is below"),
            lines: said,
        },
    }
}

/// The real host: the agent's configuration steps and seed.
pub struct AgentOrders<'a> {
    pub paths: &'a crate::paths::Paths,
    pub api: &'a crate::api::UpdaterApi,
}

impl std::fmt::Debug for AgentOrders<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentOrders")
            .field("paths", self.paths)
            .finish_non_exhaustive()
    }
}

impl OrderHost for AgentOrders<'_> {
    fn stage(&self, bytes: &[u8], sha256: &str, operator: &str) -> Result<Current, String> {
        super::files::with_api(self.paths, self.api, |host| {
            let request = super::Apply {
                bytes,
                sha256,
                operator,
                dry_run: false,
                staged: true,
            };
            match super::apply(host, &request)? {
                super::Applied::Phase(c) => Ok(*c),
                super::Applied::Checked(_) => Err("not applied".into()),
            }
        })
    }

    fn seed(&self, args: &SeedArgs, p: &Passwords) -> (Result<Vec<String>, String>, Vec<String>) {
        super::seed::run_order(
            self.paths,
            args,
            &[
                ("sql_password", p.sql_password.as_str()),
                ("reader_password", p.reader_password.as_str()),
            ],
        )
    }
}

static TAKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The service's round: an order taken on a thread of its own (a seed may
/// run minutes; the round goes on), one at a time; nothing from a core
/// without `config-orders`.
pub fn round(paths: &crate::paths::Paths) {
    use std::sync::atomic::Ordering;
    if TAKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let paths = paths.clone();
    std::thread::spawn(move || {
        take_one(&paths);
        TAKING.store(false, Ordering::SeqCst);
    });
}

/// One order taken, carried out and told.
fn take_one(paths: &crate::paths::Paths) {
    let api = match crate::update::client(paths) {
        Ok(api) => api,
        Err(e) => {
            tracing::debug!("configuration orders not asked: {e}");
            return;
        }
    };
    let has = crate::host_ports::Api::features(&api)
        .is_ok_and(|f| f.has(crate::installed_module::Features::CONFIG_ORDERS));
    if !has {
        return;
    }
    let order = match api.next_config_order() {
        Ok(Some(o)) => o,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!("configuration orders: {e}");
            return;
        }
    };
    tracing::info!(id = %order.id, kind = %order.kind, "configuration order: taken");
    let outcome = carry_out(&AgentOrders { paths, api: &api }, &order);
    let id = order.id.clone();
    // The passwords go with the order, now.
    drop(order);
    tracing::info!(ok = outcome.ok, version = ?outcome.version, "configuration order: done");
    if let Err(e) = api.config_order_done(&id, &outcome) {
        tracing::warn!("configuration order: its outcome not told: {e}");
    }
}

#[cfg(test)]
#[path = "orders_tests.rs"]
mod tests;
