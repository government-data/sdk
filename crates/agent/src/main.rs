//! `government-data-agent`: the installation's update agent. `install.sh`
//! links it as `qd`, the short name a person types on the server.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use agent::config::Config;
use agent::paths::Paths;

/// `qd --help`.
const USAGE: &str = include_str!("usage.txt");

/// The command line.
struct Args {
    paths: Paths,
    command: Option<String>,
    installation: Option<String>,
    installed: Option<String>,
    download: bool,
    every: Duration,
    once: bool,
    version: Option<String>,
    wait: bool,
    force: bool,
    /// After `module`: the action and the module's name.
    rest: Vec<String>,
    /// `enrol` and `code redeem` with the enrolment service (decision 0035).
    token_file: Option<String>,
    enrol_url: Option<String>,
}

/// The command line read, or how to exit (help, version, a usage error).
fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, ExitCode> {
    let mut a = Args {
        paths: Paths::system(),
        command: None,
        installation: None,
        installed: None,
        download: false,
        every: agent::service::EVERY,
        once: false,
        version: None,
        wait: false,
        force: false,
        rest: Vec::new(),
        token_file: None,
        enrol_url: None,
    };
    while let Some(arg) = args.next() {
        // `config init|apply|status|seed` take their own options.
        if matches!(a.command.as_deref(), Some("config" | "backup" | "origin"))
            && !matches!(arg.as_str(), "-h" | "--help")
        {
            a.rest.push(arg);
            continue;
        }
        match arg.as_str() {
            "--root" => match args.next() {
                Some(dir) => a.paths = Paths::under(&PathBuf::from(dir)),
                None => return Err(usage("--root needs a directory")),
            },
            "--installation" => match args.next() {
                Some(id) => a.installation = Some(id),
                None => return Err(usage("--installation needs an id")),
            },
            "--token-file" => match args.next() {
                Some(f) => a.token_file = Some(f),
                None => return Err(usage("--token-file needs a file")),
            },
            "--enrol-url" => match args.next() {
                Some(u) => a.enrol_url = Some(u),
                None => return Err(usage("--enrol-url needs the service's URL")),
            },
            "--installed" => match args.next() {
                Some(v) => a.installed = Some(v),
                None => return Err(usage("--installed needs a version")),
            },
            "--download" => a.download = true,
            "--every" => match args.next().and_then(|s| s.parse::<u64>().ok()) {
                Some(secs) if secs > 0 => a.every = Duration::from_secs(secs),
                _ => return Err(usage("--every needs a number of seconds above 0")),
            },
            "--once" => a.once = true,
            "--wait" => a.wait = true,
            "--force" => a.force = true,
            // After `install`, the version to install; otherwise the
            // agent's own.
            "--version" if a.command.as_deref() == Some("install") => match args.next() {
                Some(v) => a.version = Some(v),
                None => return Err(usage("install --version needs a version")),
            },
            "-h" | "--help" => {
                println!("{}", USAGE.trim_end());
                return Err(ExitCode::SUCCESS);
            }
            "-V" | "--version" => {
                println!("{}", agent::self_update::version_line());
                return Err(ExitCode::SUCCESS);
            }
            other if a.command.is_none() => a.command = Some(other.to_string()),
            other
                if matches!(
                    a.command.as_deref(),
                    Some(
                        "module"
                            | "code"
                            | "token"
                            | "credentials"
                            | "admin-link"
                            | "restore"
                            | "postgres"
                            | "renew"
                    )
                ) =>
            {
                a.rest.push(other.to_string())
            }
            other => return Err(usage(&format!("unexpected argument {other:?}"))),
        }
    }
    Ok(a)
}

fn main() -> ExitCode {
    let a = match parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let rooted = std::env::args().skip(1).any(|x| x == "--root");
    if agent::root::needs_root(a.command.as_deref(), rooted) && !agent::root::is_root() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        eprintln!("{}", agent::root::refusal(&args));
        return ExitCode::from(2);
    }
    let paths = &a.paths;
    match a.command.as_deref() {
        Some("enrol") => match (&a.token_file, &a.enrol_url) {
            (Some(file), Some(url)) => {
                enrol_with_token(paths, a.installation.as_deref(), file, url)
            }
            (None, None) => enrol(paths, a.installation.as_deref()),
            _ => usage("enrol: --token-file and --enrol-url go together"),
        },
        Some("token") => token(&a.rest),
        Some("config") if a.rest.is_empty() => config(paths),
        Some("config") => configuration(paths, &a.rest),
        Some("check") => match agent::check::run(paths, a.installed.as_deref(), a.download) {
            Ok(()) => {
                println!("check           PASS");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("check           FAIL: {err}");
                ExitCode::FAILURE
            }
        },
        Some("install") => install(paths, a.version.as_deref()),
        Some("run") => run(paths, a.every, a.once),
        Some("update") => update(paths, a.wait),
        Some("restore") => restore(paths, &a.rest),
        Some("backup") => backup(paths, &a.rest),
        Some("renew") => renew(paths, a.force, &a.rest),
        Some("module") => module(paths, &a.rest),
        Some("status") => status(paths),
        Some("doctor") => doctor(paths),
        Some("admin-link") => admin_link(paths, &a.rest, a.force),
        Some("lake-ready") => lake_ready(paths),
        Some("code") if a.rest.first().map(String::as_str) == Some("redeem") => {
            code_redeem(a.token_file.as_deref(), a.enrol_url.as_deref())
        }
        Some("code") => code(&a.rest),
        Some("version") => {
            println!("{}", agent::self_update::version_line());
            ExitCode::SUCCESS
        }
        Some("credentials") => credentials(paths, &a.rest),
        Some("postgres") => postgres(paths, &a.rest),
        Some("origin") => match agent::origin::cli::run(paths, &a.rest) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        Some(other) => usage(&format!("unknown command {other:?}")),
        None => usage("a command is needed"),
    }
}

/// `code show CODE`: an installation code's fields, one `key=value` a
/// line, for the installer (decision 0018). Exit status 2 when it is not a
/// valid code.
fn code(rest: &[String]) -> ExitCode {
    let [action, text] = rest else {
        return usage("code show needs the installation code");
    };
    if action != "show" {
        return usage(&format!("unknown code action {action:?}"));
    }
    match agent::code::show(text) {
        Ok(lines) => {
            print!("{lines}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

/// The token in a file (whitespace and the reading's leniency aside).
fn read_token(file: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("could not read {file}: {e}"))?;
    agent::token::normalize(&text)
}

/// `token check TEXT`: the canonical token, or why not (exit 1).
fn token(rest: &[String]) -> ExitCode {
    let [action, text] = rest else {
        return usage("token check needs the token");
    };
    if action != "check" {
        return usage(&format!("unknown token action {action:?}"));
    }
    match agent::token::normalize(text) {
        Ok(t) => {
            println!("{t}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `code redeem --token-file F --enrol-url U`: the token's installation
/// code from the enrolment service, printed (as `code show` reads it).
fn code_redeem(file: Option<&str>, url: Option<&str>) -> ExitCode {
    let (Some(file), Some(url)) = (file, url) else {
        return usage("code redeem needs --token-file and --enrol-url");
    };
    match read_token(file).and_then(|t| agent::enrol_service::redeem(url, &t)?.encode()) {
        Ok(code) => {
            println!("{code}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `enrol --installation ID --token-file F --enrol-url U`: the key and
/// request made (or kept), the certificate asked of the enrolment service.
fn enrol_with_token(paths: &Paths, installation: Option<&str>, file: &str, url: &str) -> ExitCode {
    let Some(installation) = installation else {
        return usage("enrol needs --installation ID");
    };
    match read_token(file)
        .and_then(|t| agent::enrol_service::certificate(paths, installation, url, &t))
    {
        Ok(serial) => {
            eprintln!(
                "certificate {} (serial {serial})",
                paths.certificate().display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `credentials sync`: each module's copy of the machine certificate and
/// its secret files' owner, now (decision 0013, ruling C1). The service
/// may run: each file is renamed into place whole.
fn credentials(paths: &Paths, rest: &[String]) -> ExitCode {
    if !matches!(rest, [action] if action == "sync") {
        return usage("credentials needs sync");
    }
    match agent::credentials::sync(paths) {
        Ok(lines) => {
            for l in lines {
                println!("{l}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// `postgres [drop-old]`: the PostgreSQL volumes since a major upgrade,
/// and the old ones removed by a person (sdk decision 0030).
fn postgres(paths: &Paths, rest: &[String]) -> ExitCode {
    use agent::pg_major::cli;
    let done = match rest {
        [] => cli::report(paths).map(|text| print!("{text}")),
        [action] if action == "drop-old" => {
            logs();
            cli::drop_old(paths).map(|removed| {
                if removed.is_empty() {
                    println!("no old PostgreSQL volume to remove");
                }
                for r in removed {
                    println!("removed {r}");
                }
            })
        }
        _ => return usage("postgres takes nothing or drop-old"),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// What is installed and what the engine is doing, from the local files.
fn status(paths: &Paths) -> ExitCode {
    match agent::status::report(paths) {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// `qd admin-link EMAIL [--force]`: the administrator's one-time link to
/// choose a password (core decision 0086), asked of the running core: what
/// a person ran as `docker exec … server admin-access`.
fn admin_link(paths: &Paths, rest: &[String], force: bool) -> ExitCode {
    let [email] = rest else {
        return usage("admin-link needs an e-mail address");
    };
    if !email.contains('@') || email.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return usage("admin-link needs an e-mail address");
    }
    let core = paths.install_dir().join("core");
    let mut cmd = std::process::Command::new("docker");
    cmd.args(["compose", "--project-name", "core", "--project-directory"])
        .arg(core.join("current"))
        .arg("--env-file")
        .arg(core.join(".env"))
        .args([
            "exec",
            "-T",
            "api",
            "/usr/local/bin/server",
            "admin-access",
            "--email",
            email,
        ]);
    if force {
        cmd.arg("--force");
    }
    // The link on stdout; the core's own log lines (an older core logs one
    // as JSON) shown only when it fails.
    cmd.stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::piped());
    match cmd.output() {
        Ok(o) if o.status.success() => ExitCode::SUCCESS,
        Ok(o) => {
            eprint!("{}", String::from_utf8_lossy(&o.stderr));
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("error: docker: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `qd doctor`: each check with how to put it right; exit 1 when one fails.
fn doctor(paths: &Paths) -> ExitCode {
    let findings = agent::doctor::run(paths);
    print!("{}", agent::doctor::report(&findings));
    if findings
        .iter()
        .any(|f| f.outcome == agent::doctor::Outcome::Fail)
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn usage(error: &str) -> ExitCode {
    eprintln!("error: {error}\n\n{}", USAGE.trim_end());
    ExitCode::from(2)
}

/// The enrolment key, made once, and its request, printed for the operator.
fn enrol(paths: &Paths, installation: Option<&str>) -> ExitCode {
    let Some(installation) = installation else {
        return usage("enrol needs --installation ID");
    };
    let done = match agent::enrol::run(paths, installation) {
        Ok(done) => done,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let key = paths.private_key();
    if done.new_key {
        eprintln!(
            "key       {} (new, 0600; it never leaves this server)",
            key.display()
        );
    } else {
        eprintln!("key       {} (kept)", key.display());
    }
    eprintln!("request   {}", paths.certificate_request().display());
    eprintln!("Send the request below to the operator for `qsdk sign-enrolment`;");
    eprintln!(
        "put the certificate they return at {}.",
        paths.certificate().display()
    );
    print!("{}", done.request_pem);
    ExitCode::SUCCESS
}

/// `config init|apply|status|seed`: an entity's configuration release
/// (decision 0024), applied by this agent.
fn configuration(paths: &Paths, rest: &[String]) -> ExitCode {
    let mut confirm = |question: &str| {
        use std::io::Write;
        print!("{question}");
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        matches!(answer.trim(), "y" | "Y" | "yes")
    };
    match agent::configuration::cli::command(paths, rest, &mut confirm) {
        Ok(lines) => {
            for l in lines {
                println!("{l}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Read and check the settings, and say what they point at.
fn config(paths: &Paths) -> ExitCode {
    match Config::load(&paths.config_file()) {
        Ok(c) => {
            println!("installation: {}", c.installation);
            println!("channel:      {:?}", c.channel);
            println!(
                "origin:       {}",
                agent::origin::describe_settings(&c, paths)
            );
            println!("state file:   {}", paths.state_file().display());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// The first platform version, under the agent's lock. Under install.sh
/// (or on a terminal) it shows short lines and keeps its JSON log in
/// `updater/install.log` ([`agent::install_output`]); its stops are said
/// as progress there, since install.sh goes on by itself.
fn install(paths: &Paths, version: Option<&str>) -> ExitCode {
    use agent::install::{adapters, Done};
    let human = agent::install_output::init_install(&paths.install_log());
    // A person joins the lake machine while this waits: an hour, with a
    // line every few minutes; `qd module add` keeps its ten minutes.
    agent::modules::provisioner::wait_for_lake_up_to(agent::install::LAKE_WAIT);
    let done = agent::service::lock(paths).and_then(|_lock| {
        let installer = adapters::Adapters::new(paths)?;
        agent::install::install(&installer, &adapters::files(paths), version)
    });
    match done {
        Ok(Done::Installed { version }) => {
            println!("installed {version}");
            ExitCode::SUCCESS
        }
        Ok(Done::Prepared { version }) if human => {
            eprintln!("install: platform {version} downloaded and checked; the core starts next");
            ExitCode::from(4)
        }
        Ok(Done::Prepared { version }) => {
            println!(
                "{version} prepared, nothing started: run the first-start commands, \
                 then run `qd install` again"
            );
            ExitCode::from(4)
        }
        Ok(Done::NeedsCertificate { version }) if human => {
            eprintln!(
                "install: platform {version}: the core runs; the agent's certificate is issued next"
            );
            ExitCode::from(3)
        }
        Ok(Done::NeedsCertificate { version }) => {
            println!(
                "{version} started; the internal certificate is missing ({}): issue it, \
                 then run `qd install` again",
                paths.internal_certificate().display()
            );
            ExitCode::from(3)
        }
        Ok(Done::WaitingForLake { version }) => {
            eprintln!(
                "install: paused: platform {version} waits for a lake machine (none was approved \
                 within {} minutes); nothing failed, run the install again to go on",
                agent::install::LAKE_WAIT.as_secs() / 60
            );
            ExitCode::from(agent::install::EXIT_WAITING_FOR_LAKE)
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// `lake-ready` (for install.sh): exit 0 when a lake machine is approved,
/// 1 when none is, 3 when the core cannot tell (not running yet, or an
/// older core).
fn lake_ready(paths: &Paths) -> ExitCode {
    match agent::update::client(paths).and_then(|api| api.lake_values()) {
        Ok(Some(_)) => {
            println!("approved");
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!("none");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("unknown: {err}");
            ExitCode::from(3)
        }
    }
}

/// One JSON object per line on stderr, into journald (decision 0027):
/// `timestamp`, `level`, `message` and the event's fields at the top.
fn logs() {
    agent::install_output::init_json();
}

/// The agent as a service: its lock, the real host, rounds until stopped.
fn run(paths: &Paths, every: Duration, once: bool) -> ExitCode {
    logs();
    // What runs, a fall back the unit's guard made, and whether this start
    // is a new binary's trial (gap 6).
    let me = agent::self_update::SelfUpdate::current(paths);
    let trial = match &me {
        Ok(me) => me.starting(),
        Err(err) => {
            tracing::warn!("the agent cannot tell its own binary, so it keeps itself: {err}");
            false
        }
    };
    let started = agent::service::lock(paths).and_then(|lock| {
        let host = agent::service::assemble(paths)?;
        let renewer = agent::service::renewer(paths)?;
        let registry = agent::service::registry(paths)?;
        Ok((lock, host, renewer, registry))
    });
    let (_lock, host, renewer, registry) = match started {
        Ok(started) => started,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    // Its start went well: a trial is over; systemd is told it is ready.
    let host = match me {
        Ok(me) => {
            me.ready(trial);
            host.with_self_update(me)
        }
        Err(_) => {
            agent::self_update::notify_ready();
            host
        }
    };
    tracing::info!(
        version = %agent::self_update::version(),
        every_secs = every.as_secs(),
        "government-data-agent runs"
    );
    let rounds = once.then_some(1);
    // Before each round: renew the internal certificate when due, and tell
    // government-data the installed modules until it has heard them (at start,
    // and again after a failure), and send the audit events it has not
    // taken yet; hand the clusters' registry token when due, and at once
    // after government-data was told the modules anew (decision 0013); when it
    // lost the token handed (its API restarted), tell the modules and hand
    // the token again in this round (decision 0021).
    // The host keeps the token (it also hands it while an update waits for
    // the joined machines).
    let host = host.with_registry(registry);
    let mut enrolment_failed = None;
    let mut before = || {
        // The release origin moved (decision 0032): the service stops for
        // its unit to start it on the new origin.
        if agent::service::origin_round(paths) {
            return true;
        }
        agent::service::renew_round(paths, &renewer, chrono::Utc::now());
        // The enrolment certificate (Roles Anywhere's) at two thirds of its
        // life, from the enrolment service (decision 0035).
        agent::enrol_renew::round(paths, chrono::Utc::now().timestamp(), &mut enrolment_failed);
        host.keep_told(chrono::Utc::now());
        agent::service::flush_audit(paths);
        agent::service::disable_left_clients(paths);
        agent::service::sync_machine_files(paths);
        agent::service::sync_gate_routes(paths);
        agent::service::sync_module_hosts(paths);
        agent::service::sync_mail(paths);
        agent::service::sync_timezone(paths);
        agent::service::sync_lake_tiebreaker(paths);
        agent::service::configuration_round(paths);
        agent::configuration::orders::round(paths);
        agent::offsite::round(paths);
        false
    };
    if agent::service::run_until(&host, &paths.state_file(), every, rounds, &mut before) {
        tracing::info!(
            "the agent stops: its service starts it again (the release's agent it put in its \
             place, or the new release origin)"
        );
        return ExitCode::from(agent::self_update::EXIT_RESTART);
    }
    ExitCode::SUCCESS
}

/// "Update now" from the server: the request filed through government-data;
/// with `wait`, followed in the state file until it ended.
fn update(paths: &Paths, wait: bool) -> ExitCode {
    use agent::update;
    let before = update::last_attempt(&paths.state_file());
    let filed = update::client(paths).and_then(|api| api.request_update());
    let id = match filed {
        Ok(id) => id,
        Err(err) if err.contains("answered 404") => {
            eprintln!("error: this government-data does not take requests from the server ({err})");
            return ExitCode::FAILURE;
        }
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    println!("update requested ({id}): the agent starts it at its next round");
    if !wait {
        return ExitCode::SUCCESS;
    }
    let every = (update::POLL, update::LIMIT);
    match update::wait(
        &paths.state_file(),
        &id,
        before.as_ref(),
        every,
        &mut std::thread::sleep,
    ) {
        Ok(end) => {
            println!("{}", end.describe());
            if end.ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// `qd restore [BACKUP]`: out of critical, under the agent's lock (the
/// service stopped): the previous version put back and the backup
/// restored; exit status 1 unless it ended restored.
fn restore(paths: &Paths, rest: &[String]) -> ExitCode {
    if rest.first().map(String::as_str) == Some("--from-remote") {
        return restore_from_remote(paths, &rest[1..]);
    }
    let arg = match rest {
        [] => None,
        [backup] => Some(backup.as_str()),
        _ => return usage("restore takes at most one backup"),
    };
    logs();
    let done = agent::service::lock(paths)
        .map_err(|e| format!("{e}: stop the service first (systemctl stop government-data-agent)"))
        .and_then(|lock| {
            let backup = agent::restore::backup(paths, arg)?;
            let host = agent::service::assemble(paths)?;
            // The registry's token too, as the service hands it: the lake
            // machines report again only once the restarted core grants
            // their role.
            let host = match agent::service::registry(paths) {
                Ok(registry) => host.with_registry(registry),
                Err(e) => {
                    tracing::warn!("the registry's token cannot be handed from here: {e}");
                    host
                }
            };
            let ended = agent::restore::retry(&host, &paths.state_file(), backup);
            drop(lock);
            ended
        });
    match done {
        Ok(o) if o.kind == updater::state::OutcomeKind::Restored => {
            println!("restored: {}", o.detail);
            println!("start the service again: systemctl start government-data-agent");
            ExitCode::SUCCESS
        }
        Ok(o) => {
            eprintln!("{:?}: {}", o.kind, o.detail);
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// `restore --from-remote NAME|latest [--from lake|remote]
/// [--stage|--databases|--moved|--finish]` (decision 0034): an off-host
/// copy put back, under the agent's lock; on a new server, the install's
/// three steps.
fn restore_from_remote(paths: &Paths, rest: &[String]) -> ExitCode {
    use agent::offsite::{remote_restore, Which};
    let mut name = None;
    let mut from = None;
    let mut step = None;
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--from" => match it.next().map(|w| Which::parse(w)) {
                Some(Ok(w)) => from = Some(w),
                Some(Err(e)) => return usage(&e),
                None => return usage("--from needs lake or remote"),
            },
            "--stage" | "--databases" | "--moved" | "--finish" if step.is_none() => {
                step = Some(a.clone())
            }
            n if !n.starts_with('-') && name.is_none() => name = Some(n.to_string()),
            other => return usage(&format!("restore --from-remote: {other:?}")),
        }
    }
    let needs_name = !matches!(
        step.as_deref(),
        Some("--databases" | "--moved" | "--finish")
    );
    if needs_name && name.is_none() {
        return usage("restore --from-remote NAME|latest [--from lake|remote] [--stage]");
    }
    let name = name.unwrap_or_default();
    logs();
    let done = agent::service::lock(paths)
        .map_err(|e| format!("{e}: stop the service first (systemctl stop government-data-agent)"))
        .and_then(|lock| {
            let lines = match step.as_deref() {
                Some("--stage") => remote_restore::stage(paths, &name, from),
                Some("--databases") => remote_restore::databases(paths),
                Some("--moved") => remote_restore::moved(paths),
                Some("--finish") => remote_restore::finish(paths),
                _ => remote_restore::run(paths, &name, from),
            };
            drop(lock);
            lines
        });
    match done {
        Ok(lines) => {
            for l in lines {
                println!("{l}");
            }
            if step.is_none() {
                println!(
                    "restored: start the service again: systemctl start government-data-agent"
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// `backup …` (decision 0034): a backup now, its off-host copies, their
/// target and key.
fn backup(paths: &Paths, rest: &[String]) -> ExitCode {
    if !matches!(rest.first().map(String::as_str), Some("status" | "list")) {
        logs();
    }
    match agent::offsite::cli::run(paths, rest) {
        Ok(lines) => {
            for l in lines {
                println!("{l}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// `module add|remove|rotate NAME` and `module purge NAME [--confirm
/// NAME]`, under the agent's lock (decisions 0002 and 0009).
fn module(paths: &Paths, rest: &[String]) -> ExitCode {
    use agent::modules::{adapters::Adapters, add, purge::purge, remove, rotate::rotate};
    type Act = Box<dyn Fn(&Adapters, &str) -> Result<Vec<String>, String>>;
    let (action, name, act): (&String, &String, Act) = match rest {
        [action, name] if action == "purge" => {
            let typed = confirmation(name);
            (action, name, Box::new(move |h, m| purge(h, m, &typed)))
        }
        [action, name, flag, typed] if action == "purge" && flag == "--confirm" => {
            let typed = typed.clone();
            (action, name, Box::new(move |h, m| purge(h, m, &typed)))
        }
        [action, name] => match action.as_str() {
            "add" => (
                action,
                name,
                Box::new({
                    let paths = paths.clone();
                    move |h, m| {
                        use agent::modules::ModuleHost;
                        let mut warnings = add(h, m).map(print_gets)?;
                        let manifest = h.manifest(m).ok().flatten();
                        warnings.extend(agent::configuration::dashboards_after_add_here(
                            &paths,
                            manifest.as_ref(),
                        ));
                        Ok(warnings)
                    }
                }),
            ),
            "remove" => (action, name, Box::new(|h, m| remove(h, m))),
            "rotate" => (action, name, Box::new(|h, m| rotate(h, m))),
            other => return usage(&format!("module {other:?}: add, remove, rotate or purge")),
        },
        _ => return usage("module needs add, remove, rotate or purge, and a module's name"),
    };
    logs();
    let done = agent::service::lock(paths)
        .map_err(|e| format!("{e}: stop the service first (systemctl stop government-data-agent)"))
        .and_then(|_lock| act(&Adapters::new(paths)?, name));
    match done {
        Ok(warnings) => {
            for w in warnings {
                eprintln!("warning: {w}");
            }
            println!("{action} {name}: done");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// What an added module got, one line each; its warnings for the caller.
fn print_gets(added: agent::modules::Added) -> Vec<String> {
    for g in &added.gets {
        println!("gets {g}");
    }
    added.warnings
}

/// The module's name, typed by the person to confirm a purge.
fn confirmation(module: &str) -> String {
    use std::io::Write;
    print!("purge deletes {module} and its data after a backup; type {module} to go on: ");
    let _ = std::io::stdout().flush();
    let mut typed = String::new();
    let _ = std::io::stdin().read_line(&mut typed);
    typed.trim().to_string()
}

/// `qd renew [--timeout MINUTES]`: every certificate of the installation
/// renewed now ([`agent::renew_all`]); `qd renew --agent-only [--force]`:
/// the agent's own, as the command was.
fn renew(paths: &Paths, force: bool, rest: &[String]) -> ExitCode {
    let mut agent_only = false;
    let mut minutes = None;
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--agent-only" => agent_only = true,
            "--enrolment" => return agent::enrol_renew::command(paths),
            "--timeout" => match it.next() {
                Some(m) => minutes = Some(m.as_str()),
                None => return usage("--timeout needs minutes"),
            },
            other => return usage(&format!("renew: unexpected argument {other:?}")),
        }
    }
    if agent_only {
        return renew_agent(paths, force);
    }
    let wait = match agent::renew_all::timeout(minutes) {
        Ok(wait) => wait,
        Err(e) => return usage(&e),
    };
    if let Err(err) = agent::origin::refuse_during_update(paths) {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }
    let api = match agent::update::client(paths) {
        Ok(api) => api,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let own = OwnCertificate { paths };
    let ended = agent::renew_all::run(&api, &own, wait, &mut std::thread::sleep, &mut |line| {
        println!("{line}")
    });
    match ended {
        Ok(agent::renew_all::Ended::Done) => ExitCode::SUCCESS,
        Ok(agent::renew_all::Ended::Partly) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// The agent's own certificate for [`agent::renew_all`]: renewed here
/// under the agent's lock, or asked of the running service, which holds it.
struct OwnCertificate<'a> {
    paths: &'a Paths,
}

impl agent::renew_all::OwnCertificate for OwnCertificate<'_> {
    fn serial(&self) -> Result<String, String> {
        agent::service::renewer(self.paths)?.serial()
    }

    fn renew(&self) -> Result<bool, String> {
        match agent::service::lock(self.paths) {
            Ok(_lock) => {
                agent::service::renewer(self.paths)?.renew_now()?;
                Ok(true)
            }
            Err(e) if e.contains("another agent runs") => {
                let file = agent::service::renew_request_file(self.paths);
                std::fs::write(&file, format!("{}\n", chrono::Utc::now().to_rfc3339()))
                    .map_err(|e| format!("{}: {e}", file.display()))?;
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}

/// `renew --enrolment`: the enrolment certificate from the enrolment
/// service now (decision 0035), or by the running service at its next round.
/// The internal certificate renewed when due, or now with `force`, under
/// the agent's lock (the service renews too).
fn renew_agent(paths: &Paths, force: bool) -> ExitCode {
    use agent::api::renew::Renewal;
    let renewed = agent::service::lock(paths)
        .map_err(|e| format!("{e}: stop the service first (systemctl stop government-data-agent)"))
        .and_then(|lock| {
            agent::origin::refuse_during_update(paths)?;
            Ok((lock, agent::service::renewer(paths)?))
        })
        .and_then(|(_lock, renewer)| {
            let done = if force {
                renewer
                    .renew_now()
                    .map(|not_after| Renewal::Renewed { not_after })
            } else {
                renewer.renew_if_due(chrono::Utc::now())
            }?;
            Ok((done, renewer.serial()?))
        });
    match renewed {
        Ok((Renewal::Renewed { not_after }, serial)) => {
            println!("renewed: certificate {serial} until {not_after}");
            ExitCode::SUCCESS
        }
        Ok((Renewal::NotDue { not_after }, serial)) => {
            println!(
                "not due: certificate {serial} until {not_after} (`qd renew --agent-only --force` \
                 renews now)"
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn rest(args: &[&str]) -> Vec<String> {
        match parse(args.iter().map(|s| s.to_string())) {
            Ok(a) => a.rest,
            Err(code) => panic!("{args:?} refused: {code:?}"),
        }
    }

    #[test]
    fn the_commands_that_take_words_get_them() {
        assert_eq!(rest(&["postgres", "drop-old"]), ["drop-old"]);
        assert!(rest(&["postgres"]).is_empty());
        assert_eq!(
            rest(&["restore", "--from-remote", "B"]),
            ["--from-remote", "B"]
        );
        assert_eq!(rest(&["backup", "key", "show"]), ["key", "show"]);
        assert_eq!(rest(&["module", "add", "docs"]), ["add", "docs"]);
        assert_eq!(
            rest(&["renew", "--agent-only", "--timeout", "5"]),
            ["--agent-only", "--timeout", "5"]
        );
    }
}
