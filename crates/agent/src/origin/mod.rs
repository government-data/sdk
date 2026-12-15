//! The release origin and its move (decision 0032).
//!
//! The origin is where the installation reads its signed index, packages
//! and images (`[origin]` of `agent.toml`, decision 0033; `[aws]` before
//! it): the store (an S3 bucket and prefix, or an HTTPS base) and how it is
//! reached (Roles Anywhere, an access key, the enrolment certificate, or
//! nothing), the OCI registry and its login, and the index public key
//! pinned at enrolment (`index-key.pem`).
//!
//! A publisher moves it by writing a `moved_to` into the current index
//! (`qsdk origin move`): signed by the key the installation trusts, it may
//! announce the new origin's key (a key rotation). Reading it, the agent
//! notes it ([`note_index`]); the service's next round ([`round`]) probes
//! the new origin ([`probe`]: credentials there, its index verified with
//! the announced key, its registry, a report written) and only then
//! switches ([`switch`]): the files it changes are copied first to
//! `origin/previous/`, a journal says a switch is under way (an interrupted
//! one is undone at the next start, [`recover`]), `agent.toml` is renamed
//! into place last. Then the service stops for its unit to start it on the
//! new origin. A probe that fails leaves the old origin in place, says why
//! (`qd status`, `qd doctor`, the Updates page) and is tried again an hour
//! later. An administrator does the same by hand (`qd origin set`), checks
//! an origin (`qd origin check`) and goes back (`qd origin revert`), which
//! also keeps the agent from taking the same announced move again.
//!
//! Nothing here prints an ARN or a credential: an origin is shown by its
//! URL, its authentication kind, its registry and the key's fingerprint.

pub mod cli;
pub mod probe;

use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use index_model::{Index, Origin, ReleaseOrigin};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::paths::Paths;

/// How long after a failed probe the same announced move is tried again.
pub const RETRY_AFTER: chrono::Duration = chrono::Duration::hours(1);

/// `how` of a move: announced in the index, set by a person, or a revert.
pub const ANNOUNCED: &str = "announced";
pub const BY_HAND: &str = "by_hand";
pub const REVERTED: &str = "reverted";

/// What the agent keeps of its origin, in `/etc/government-data/origin/`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OriginState {
    /// The move the index last read announces, not taken yet.
    #[serde(deserialize_with = "any_origin_opt")]
    pub announced: Option<ReleaseOrigin>,
    /// The last move taken.
    pub moved: Option<Moved>,
    /// The last attempt that failed: the origin was kept.
    pub failed: Option<Failed>,
    /// Announced moves (their fingerprints) a person went back from: not
    /// taken again by the service.
    pub declined: Vec<String>,
}

/// A move taken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    /// The announced record's fingerprint, or of the origin set by hand.
    pub fingerprint: String,
    pub at: String,
    /// [`ANNOUNCED`], [`BY_HAND`] or [`REVERTED`].
    pub how: String,
    #[serde(deserialize_with = "any_origin")]
    pub from: ReleaseOrigin,
    #[serde(deserialize_with = "any_origin")]
    pub to: ReleaseOrigin,
}

/// An attempt that failed, the origin kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub fingerprint: String,
    pub at: String,
    pub reason: String,
    #[serde(deserialize_with = "any_origin")]
    pub target: ReleaseOrigin,
}

/// An origin as a state file of decision 0032 (the AWS form) or 0033 wrote
/// it.
#[derive(Deserialize)]
#[serde(untagged)]
enum AnyOrigin {
    Generic(ReleaseOrigin),
    Legacy(Origin),
}

impl From<AnyOrigin> for ReleaseOrigin {
    fn from(o: AnyOrigin) -> Self {
        match o {
            AnyOrigin::Generic(g) => g,
            AnyOrigin::Legacy(l) => ReleaseOrigin::from_legacy(&l),
        }
    }
}

fn any_origin<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ReleaseOrigin, D::Error> {
    AnyOrigin::deserialize(d).map(Into::into)
}

fn any_origin_opt<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<ReleaseOrigin>, D::Error> {
    Option::<AnyOrigin>::deserialize(d).map(|o| o.map(Into::into))
}

/// The journal of a switch under way.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Journal {
    fingerprint: String,
    how: String,
    at: String,
}

/// The origin's files.
#[derive(Debug, Clone)]
pub struct OriginFiles {
    paths: Paths,
}

impl OriginFiles {
    pub fn new(paths: &Paths) -> Self {
        Self {
            paths: paths.clone(),
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.paths.config_dir().join("origin")
    }

    pub fn state_file(&self) -> PathBuf {
        self.dir().join("state.json")
    }

    /// The copies of the files a switch changes, as they were before it.
    pub fn previous_dir(&self) -> PathBuf {
        self.dir().join("previous")
    }

    fn journal(&self) -> PathBuf {
        self.dir().join("switching.json")
    }

    /// The files a switch changes: agent.toml, the pinned key, the last
    /// sequence accepted (the new origin's index counts on its own) and the
    /// origin's secrets (decision 0033).
    fn changed(&self) -> [(PathBuf, &'static str); 5] {
        [
            (self.paths.config_file(), "agent.toml"),
            (self.paths.index_key(), "index-key.pem"),
            (self.paths.index_seen(), "index-seen.json"),
            (
                crate::source::secrets::access_key_file(&self.paths),
                "access-key",
            ),
            (
                crate::source::secrets::registry_password_file(&self.paths),
                "registry-password",
            ),
        ]
    }

    pub fn load(&self) -> Result<OriginState, String> {
        let path = self.state_file();
        match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(OriginState::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn save(&self, state: &OriginState) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(state).map_err(|e| e.to_string())?;
        write_private(&self.state_file(), &bytes)
    }
}

/// The origin in use: `[origin]` (or `[aws]`) of agent.toml and the
/// pinned key.
pub fn current(paths: &Paths) -> Result<(Config, ReleaseOrigin), String> {
    let config = Config::load(&paths.config_file())?;
    let key = std::fs::read_to_string(paths.index_key())
        .map_err(|e| format!("the pinned index key {}: {e}", paths.index_key().display()))?;
    let origin = of_config(&config, Some(key));
    Ok((config, origin))
}

fn of_config(config: &Config, index_key: Option<String>) -> ReleaseOrigin {
    config.origin.release_origin(index_key)
}

/// The settings `target` gives this server, its own (`ca_file`,
/// `signing_helper`) kept from `config`, `ca_file` replaced when given.
pub fn settings_for(
    config: &Config,
    target: &ReleaseOrigin,
    ca_file: Option<&Option<PathBuf>>,
) -> crate::config::OriginSettings {
    let mut s = crate::config::OriginSettings::of_release_origin(target, &config.origin);
    if let Some(ca) = ca_file {
        s.ca_file.clone_from(ca);
    }
    s
}

fn dev() -> Option<aws_client::dev::DevEndpoint> {
    aws_client::dev::DevEndpoint::from_env().ok().flatten()
}

/// The registry an origin's images are pulled from: the one it names, or
/// its role's account's ECR in its region (the emulator's name in the
/// development mode).
pub fn registry_host(origin: &ReleaseOrigin) -> String {
    if !origin.registry.is_empty() {
        return origin.registry.clone();
    }
    match dev() {
        Some(dev) => dev.registry_host(
            origin.account(),
            origin.region.as_deref().unwrap_or_default(),
        ),
        None => origin.aws_registry(),
    }
}

/// A key's fingerprint as people compare it: the SHA-256 of its PEM's
/// DER, 16 hex digits.
pub fn key_fingerprint(pem: &str) -> String {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let body: String = pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect::<Vec<_>>()
        .concat();
    let der = base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .unwrap_or_default();
    hex::encode(Sha256::digest(der))[..16].to_string()
}

/// An origin's store in words: its URL, with the region and the endpoint
/// of an S3 one.
pub fn store_words(o: &ReleaseOrigin) -> String {
    let mut s = o.url.trim_end_matches('/').to_string();
    let mut extra = Vec::new();
    if o.url.starts_with("s3://") {
        if let Some(r) = &o.region {
            extra.push(format!("in {r}"));
        }
        if let Some(e) = &o.endpoint {
            extra.push(format!("at {}", e.trim_end_matches('/')));
        }
    }
    if !extra.is_empty() {
        s.push_str(&format!(" ({})", extra.join(" ")));
    }
    s
}

/// An origin in words: its URL, its authentication, its registry and the
/// key's fingerprint; never an ARN, a user's password or an access key.
pub fn describe(o: &ReleaseOrigin) -> String {
    let mut s = format!(
        "{}, auth {}, registry {} ({})",
        store_words(o),
        o.auth,
        registry_host(o),
        o.registry_kind()
    );
    if let Some(k) = &o.index_key {
        s.push_str(&format!(", index key {}", key_fingerprint(k)));
    }
    s
}

/// The settings' origin in words, with the pinned key's fingerprint when
/// it reads.
pub fn describe_settings(config: &Config, paths: &Paths) -> String {
    let key = std::fs::read_to_string(paths.index_key()).ok();
    let mut d = describe(&of_config(config, key));
    if config.legacy_aws {
        d.push_str(" (agent.toml's [aws])");
    }
    d
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// What a verified index says of the origin, noted for the service's next
/// round: its move (a new one replaces the one noted; one a person's revert
/// declined is noted too, for `qd origin set --announced`, and the round
/// leaves it), or none (the publisher cancelled it).
pub fn note_index(paths: &Paths, index: &Index) {
    let files = OriginFiles::new(paths);
    let done = files.load().and_then(|mut state| {
        let announced = index
            .announced_move()
            .filter(|o| !current(paths).is_ok_and(|(_, c)| c.same_place(o)));
        if state.announced == announced {
            return Ok(());
        }
        match &announced {
            Some(o) if state.declined.contains(&o.fingerprint()) => tracing::info!(
                origin = %o.fingerprint(),
                "the index announces a move of the release origin gone back from (declined; \
                 `qd origin set --announced` takes it): {}",
                describe(o)
            ),
            Some(o) => tracing::info!(
                origin = %o.fingerprint(),
                "the index announces that the release origin moved: {}",
                describe(o)
            ),
            None => tracing::info!("the index no longer announces a move of the release origin"),
        }
        // A failure of a move no longer announced says nothing any more.
        let still = announced.as_ref().map(ReleaseOrigin::fingerprint);
        if state
            .failed
            .as_ref()
            .is_some_and(|f| Some(&f.fingerprint) != still.as_ref())
        {
            state.failed = None;
        }
        state.announced = announced;
        files.save(&state)
    });
    if let Err(e) = done {
        tracing::warn!("the release origin's move could not be noted: {e}");
    }
}

impl OriginState {
    /// The move announced, unless a person's revert declined it.
    pub fn pending(&self) -> Option<&ReleaseOrigin> {
        self.announced
            .as_ref()
            .filter(|a| !self.declined.contains(&a.fingerprint()))
    }

    /// The move announced and declined by a person's revert.
    pub fn declined_announced(&self) -> Option<&ReleaseOrigin> {
        self.announced
            .as_ref()
            .filter(|a| self.declined.contains(&a.fingerprint()))
    }
}

/// Undo a switch cut halfway (its journal is there): the previous files
/// put back. `Ok(true)` when one was undone.
pub fn recover(paths: &Paths) -> Result<bool, String> {
    let files = OriginFiles::new(paths);
    let journal = files.journal();
    let Ok(bytes) = std::fs::read(&journal) else {
        return Ok(false);
    };
    let j: Option<Journal> = serde_json::from_slice(&bytes).ok();
    restore_previous(&files)?;
    let mut state = files.load()?;
    if let (Some(j), Some(target)) = (&j, state.announced.clone()) {
        state.failed = Some(Failed {
            fingerprint: j.fingerprint.clone(),
            at: now(),
            reason: "the switch was interrupted; the previous origin was put back".into(),
            target,
        });
    }
    files.save(&state)?;
    remove(&journal)?;
    tracing::warn!(
        "a switch of the release origin was interrupted: the previous origin was put back"
    );
    Ok(true)
}

/// What a person gives with a move by hand (`qd origin set`): secrets to
/// put in `origin/` and a CA file for the new origin's TLS. The service's
/// own switches give none.
#[derive(Debug, Clone, Default)]
pub struct Given {
    pub secrets: crate::source::secrets::Secrets,
    /// `Some(None)`: no CA file any more; `None`: kept.
    pub ca_file: Option<Option<PathBuf>>,
}

/// Switch to `target` (probed already): the files copied to
/// `origin/previous/`, the journal written, the new key and an empty
/// sequence record put, agent.toml renamed into place last; then the state
/// says so and the journal goes.
pub fn switch(paths: &Paths, target: &ReleaseOrigin, how: &str) -> Result<Moved, String> {
    switch_given(paths, target, how, &Given::default())
}

/// [`switch`] with what a person gave: its secrets written (0600) with the
/// other files, so a revert puts the old ones back.
pub fn switch_given(
    paths: &Paths,
    target: &ReleaseOrigin,
    how: &str,
    given: &Given,
) -> Result<Moved, String> {
    target.validate()?;
    let files = OriginFiles::new(paths);
    recover(paths)?;
    let (config, from) = current(paths)?;
    let same = from.same_place(target)
        && target
            .index_key
            .as_ref()
            .is_none_or(|k| from.index_key.as_ref() == Some(k));
    // The same origin with another CA file (an [aws] installation readying
    // for a move to a store or registry under a private CA): taken, the
    // sequence record kept (the index is the same one).
    let new_ca = given
        .ca_file
        .as_ref()
        .is_some_and(|ca| ca.as_ref() != config.origin.ca_file.as_ref());
    if same && !new_ca {
        return Err(format!(
            "the installation already uses {}",
            describe(target)
        ));
    }
    let text = std::fs::read_to_string(paths.config_file())
        .map_err(|e| format!("{}: {e}", paths.config_file().display()))?;
    let rewritten = rewrite_origin(&text, target, &config, given.ca_file.as_ref())?;
    let checked = Config::parse(&rewritten).map_err(|e| format!("the new agent.toml: {e}"))?;
    if !of_config(&checked, None).same_place(target) {
        return Err("the new agent.toml does not name the new origin".into());
    }

    copy_previous(&files)?;
    let fingerprint = target.fingerprint();
    let journal = Journal {
        fingerprint: fingerprint.clone(),
        how: how.into(),
        at: now(),
    };
    write_private(
        &files.journal(),
        &serde_json::to_vec(&journal).map_err(|e| e.to_string())?,
    )?;
    if let Some(pem) = &target.index_key {
        write_file(&paths.index_key(), pem.as_bytes(), 0o644)?;
    }
    if !same {
        remove(&paths.index_seen())?;
    }
    if let Some((id, secret)) = &given.secrets.access_key {
        if [id, secret].iter().any(|v| v.contains(['"', '\\', '\n'])) {
            return Err("the access key holds a character its file cannot keep".into());
        }
        let text = format!("access_key_id = \"{id}\"\nsecret_access_key = \"{secret}\"\n");
        write_private(
            &crate::source::secrets::access_key_file(paths),
            text.as_bytes(),
        )?;
    }
    if let Some(pw) = &given.secrets.registry_password {
        write_private(
            &crate::source::secrets::registry_password_file(paths),
            format!("{pw}\n").as_bytes(),
        )?;
    }
    write_file(&paths.config_file(), rewritten.as_bytes(), 0o644)?;

    let mut state = files.load()?;
    let mut to = target.clone();
    if to.index_key.is_none() {
        to.index_key.clone_from(&from.index_key);
    }
    let moved = Moved {
        fingerprint,
        at: journal.at.clone(),
        how: how.into(),
        from,
        to,
    };
    state.moved = Some(moved.clone());
    state.failed = None;
    if state
        .announced
        .as_ref()
        .is_some_and(|a| a.same_place(target))
    {
        state.announced = None;
    }
    files.save(&state)?;
    remove(&files.journal())?;
    ask_the_new_origin(paths);
    Ok(moved)
}

/// After a switch: what the old origin's index said of the installed
/// version's support is forgotten and the next round asks the new origin's
/// index at once, not an hour later. Its failure is only said.
fn ask_the_new_origin(paths: &Paths) {
    let file = paths.state_file();
    match updater::state::State::load(&file) {
        Ok(Some(mut s)) => {
            s.last_check = None;
            s.support = None;
            if let Err(e) = s.save(&file) {
                tracing::warn!(
                    "the next round may ask the new origin's index only within the hour: {e}"
                );
            }
        }
        Ok(None) => {}
        Err(e) => {
            tracing::warn!(
                "the next round may ask the new origin's index only within the hour: {e}"
            )
        }
    }
}

/// Go back to the origin before the last switch: the copies put back and
/// the origin left kept as the new copies (a second revert goes forward
/// again). An announced move gone back from is declined: the service does
/// not take it again by itself.
pub fn revert(paths: &Paths) -> Result<Moved, String> {
    let files = OriginFiles::new(paths);
    recover(paths)?;
    let previous = files.previous_dir();
    if !previous.join("agent.toml").exists() {
        return Err("no previous origin is kept: nothing to go back to".into());
    }
    let (_, left) = current(paths)?;
    let mut state = files.load()?;
    // Swap: the files in use become the copies, the copies the files.
    let swap = files.dir().join("previous.swap");
    let _ = std::fs::remove_dir_all(&swap);
    std::fs::rename(&previous, &swap).map_err(|e| format!("{}: {e}", previous.display()))?;
    let journal = Journal {
        fingerprint: String::new(),
        how: REVERTED.into(),
        at: now(),
    };
    copy_previous(&files)?;
    write_private(
        &files.journal(),
        &serde_json::to_vec(&journal).map_err(|e| e.to_string())?,
    )?;
    put_back(&files, &swap)?;
    let _ = std::fs::remove_dir_all(&swap);
    let (_, back) = current(paths)?;
    if let Some(m) = state.moved.as_ref().filter(|m| m.how == ANNOUNCED) {
        if !state.declined.contains(&m.fingerprint) {
            state.declined.push(m.fingerprint.clone());
        }
    }
    let moved = Moved {
        fingerprint: back.fingerprint(),
        at: journal.at,
        how: REVERTED.into(),
        from: left,
        to: back,
    };
    state.moved = Some(moved.clone());
    state.failed = None;
    state.announced = None;
    files.save(&state)?;
    remove(&files.journal())?;
    ask_the_new_origin(paths);
    Ok(moved)
}

/// Copy the files a switch changes into `origin/previous/` (made whole
/// beside it, then renamed over the old copies).
fn copy_previous(files: &OriginFiles) -> Result<(), String> {
    let dir = files.dir();
    make_private_dir(&dir)?;
    let partial = dir.join("previous.new");
    let _ = std::fs::remove_dir_all(&partial);
    make_private_dir(&partial)?;
    for (path, name) in files.changed() {
        match std::fs::read(&path) {
            Ok(bytes) => write_private(&partial.join(name), &bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    let previous = files.previous_dir();
    let _ = std::fs::remove_dir_all(&previous);
    std::fs::rename(&partial, &previous).map_err(|e| format!("{}: {e}", previous.display()))?;
    sync_dir(&dir);
    Ok(())
}

/// The copies in `from` put in place (a file without a copy removed:
/// the sequence record may not have existed).
fn put_back(files: &OriginFiles, from: &Path) -> Result<(), String> {
    for (path, name) in files.changed() {
        match std::fs::read(from.join(name)) {
            Ok(bytes) => {
                let mode = if matches!(name, "index-seen.json" | "access-key" | "registry-password")
                {
                    0o600
                } else {
                    0o644
                };
                write_file(&path, &bytes, mode)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => remove(&path)?,
            Err(e) => return Err(format!("{}: {e}", from.join(name).display())),
        }
    }
    Ok(())
}

fn restore_previous(files: &OriginFiles) -> Result<(), String> {
    let previous = files.previous_dir();
    if !previous.join("agent.toml").exists() {
        return Err(format!(
            "a switch of the release origin was interrupted and {} holds no copy: \
             check agent.toml by hand",
            previous.display()
        ));
    }
    put_back(files, &previous)
}

/// agent.toml's text for `target`: `[aws]`, `[origin]` and its subtables
/// left out, every other line kept, the new `[origin]` (decision 0033)
/// appended; this server's own `ca_file` and `signing_helper` kept (the
/// CA file replaced when `ca_file` says). A `helper_image` in the old
/// origin's registry follows to the new one (same repository and digest).
pub fn rewrite_origin(
    text: &str,
    target: &ReleaseOrigin,
    config: &Config,
    ca_file: Option<&Option<PathBuf>>,
) -> Result<String, String> {
    let settings = settings_for(config, target, ca_file);
    let table = settings.toml()?;
    let mut out = String::new();
    let mut skipping = false;
    let mut root = true;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            root = false;
            let name = trimmed.trim_matches(['[', ']']).trim();
            skipping = name == "aws" || name == "origin" || name.starts_with("origin.");
        }
        if skipping {
            continue;
        }
        let key = trimmed.split('=').next().unwrap_or_default().trim();
        if root && key == "helper_image" {
            if let Some(i) = helper_image_after(config, target) {
                if i.contains(['"', '\\']) {
                    return Err("helper_image holds a character agent.toml cannot keep".into());
                }
                out.push_str(&format!("helper_image = \"{i}\"\n"));
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    out.push('\n');
    out.push_str(&table);
    Ok(out)
}

/// agent.toml's `helper_image` once the origin is `target`: one in the old
/// origin's registry follows to the new one (same repository and digest;
/// from one ECR to another only the host changes, otherwise the images'
/// prefix: `<registry>[/path]`); one elsewhere stays.
pub fn helper_image_after(config: &Config, target: &ReleaseOrigin) -> Option<String> {
    let dev = dev();
    let new = settings_for(config, target, None);
    let (old_prefix, new_prefix) = if config.origin.ecr_implied() && new.ecr_implied() {
        (
            crate::config::registry_host(&config.origin, dev.as_ref()),
            crate::config::registry_host(&new, dev.as_ref()),
        )
    } else {
        (
            crate::config::images_prefix(&config.origin, dev.as_ref()),
            crate::config::images_prefix(&new, dev.as_ref()),
        )
    };
    config.helper_image.as_deref().map(|image| {
        match image.strip_prefix(&format!("{old_prefix}/")) {
            Some(rest) => format!("{new_prefix}/{rest}"),
            None => image.to_string(),
        }
    })
}

/// What the service's round did with the origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Round {
    /// Nothing announced, declined, or a failed probe not due again.
    Nothing,
    /// An update is under way: the move waits for it to end.
    Waits,
    /// Switched: the service stops for its unit to start it on the new
    /// origin.
    Switched(Box<Moved>),
    /// The probe or the switch failed: the old origin kept.
    Failed(String),
}

/// What probes an origin (the real one asks AWS; tests answer).
pub trait Prober {
    fn probe(&self, target: &ReleaseOrigin) -> Result<probe::Probed, String>;
    /// After a switch: the helper image from the new registry, so a restore
    /// never has to pull it. Its failure is only said.
    fn pull_tools(&self, probed: &probe::Probed) -> Result<(), String>;
}

/// The phase of an update under way (neither idle nor prepared), which a
/// move of the origin, by the service or by hand, and a renewal by hand
/// wait for: a rollback pulls the old images from the origin it began on,
/// and the update's calls present the certificate it began with.
pub fn update_under_way(paths: &Paths) -> Option<String> {
    updater::state::State::load(&paths.state_file())
        .ok()
        .flatten()
        .filter(|s| {
            !matches!(
                s.phase,
                updater::state::Phase::Idle | updater::state::Phase::Prepared { .. }
            )
        })
        .map(|s| s.phase.name().to_string())
}

/// [`update_under_way`] as a refusal for a command run by hand.
pub fn refuse_during_update(paths: &Paths) -> Result<(), String> {
    match update_under_way(paths) {
        Some(phase) => Err(format!(
            "an update is under way ({phase}): run it again once it ended"
        )),
        None => Ok(()),
    }
}

/// The service's round, before the engine's: an interrupted switch undone;
/// an announced move, not declined, probed and taken while no update is
/// under way (idle or prepared), a failed one again after
/// [`RETRY_AFTER`].
pub fn round(paths: &Paths, prober: &dyn Prober, at: DateTime<Utc>) -> Round {
    if let Err(e) = recover(paths) {
        return Round::Failed(e);
    }
    let files = OriginFiles::new(paths);
    let mut state = match files.load() {
        Ok(s) => s,
        Err(e) => return Round::Failed(e),
    };
    let Some(target) = state.announced.clone() else {
        return Round::Nothing;
    };
    let fingerprint = target.fingerprint();
    if state.declined.contains(&fingerprint) {
        return Round::Nothing;
    }
    if update_under_way(paths).is_some() {
        return Round::Waits;
    }
    let recent = state.failed.as_ref().is_some_and(|f| {
        f.fingerprint == fingerprint
            && DateTime::parse_from_rfc3339(&f.at)
                .is_ok_and(|t| at - t.with_timezone(&Utc) < RETRY_AFTER)
    });
    if recent {
        return Round::Nothing;
    }
    let outcome = prober
        .probe(&target)
        .and_then(|probed| switch(paths, &target, ANNOUNCED).map(|m| (m, probed)));
    match outcome {
        Ok((moved, probed)) => {
            tracing::info!(
                origin = %moved.fingerprint,
                "the release origin moved: {} (was {}); `qd origin revert` goes back",
                describe(&moved.to),
                describe(&moved.from)
            );
            if let Err(e) = prober.pull_tools(&probed) {
                tracing::warn!("the helper image was not pulled from the new registry: {e}");
            }
            Round::Switched(Box::new(moved))
        }
        Err(reason) => {
            tracing::warn!(
                origin = %fingerprint,
                "the release origin did not move, the current one is kept: {reason}"
            );
            if let Ok(s) = files.load() {
                state = s;
            }
            state.failed = Some(Failed {
                fingerprint,
                at: at.to_rfc3339_opts(SecondsFormat::Secs, true),
                reason: reason.clone(),
                target,
            });
            if let Err(e) = files.save(&state) {
                tracing::warn!("the failed move could not be noted: {e}");
            }
            Round::Failed(reason)
        }
    }
}

/// The origin as the core's Updates page shows it (in the state the agent
/// sends): never an ARN.
pub fn report(paths: &Paths) -> Option<serde_json::Value> {
    let (_, current) = current(paths).ok()?;
    let state = OriginFiles::new(paths).load().unwrap_or_default();
    // `url`, `auth`, `registry` and `registry_auth` (decision 0033); an S3
    // origin also says `bucket` and `region`, which a core of decision
    // 0032 shows.
    let brief = |o: &ReleaseOrigin| {
        let mut v = serde_json::json!({
            "url": o.url.trim_end_matches('/'),
            "auth": o.auth,
            "registry": registry_host(o),
            "registry_auth": o.registry_kind(),
            "index_key": o.index_key.as_deref().map(key_fingerprint),
        });
        if let Ok(index_model::Location::S3 { bucket, .. }) = o.location() {
            v["bucket"] = bucket.into();
            v["region"] = o.region.clone().unwrap_or_default().into();
        }
        if let Some(e) = &o.endpoint {
            v["endpoint"] = e.trim_end_matches('/').into();
        }
        v
    };
    let mut v = serde_json::json!({ "current": brief(&current) });
    if let Some(m) = &state.moved {
        v["moved"] = serde_json::json!({
            "at": m.at, "how": m.how, "from": brief(&m.from), "fingerprint": m.fingerprint,
        });
    }
    if let Some(a) = state.pending() {
        v["pending"] = serde_json::json!({
            "to": brief(a), "at": a.at, "note": a.note, "fingerprint": a.fingerprint(),
        });
    }
    if let Some(f) = &state.failed {
        v["failed"] = serde_json::json!({
            "to": brief(&f.target), "at": f.at, "reason": f.reason, "fingerprint": f.fingerprint,
        });
    }
    Some(v)
}

/// `qd status`'s lines.
pub fn status_lines(paths: &Paths) -> String {
    let Ok((_, current)) = current(paths) else {
        return String::new();
    };
    let state = OriginFiles::new(paths).load().unwrap_or_default();
    let mut out = format!("origin:   {}\n", describe(&current));
    if let Some(m) = &state.moved {
        out.push_str(&format!(
            "          moved {} at {} from {}\n",
            m.how,
            m.at,
            store_words(&m.from)
        ));
    }
    if let Some(a) = state.pending() {
        out.push_str(&format!(
            "          a move is announced to {}\n",
            store_words(a)
        ));
    }
    if let Some(a) = state.declined_announced() {
        out.push_str(&format!(
            "          a move to {} is announced, declined (`qd origin set --announced` takes it)\n",
            store_words(a)
        ));
    }
    if let Some(f) = &state.failed {
        out.push_str(&format!(
            "          WARN the move to {} failed at {}, the current origin kept: {}\n",
            store_words(&f.target),
            f.at,
            f.reason
        ));
    }
    out
}

/// `qd doctor`'s finding.
pub fn doctor(paths: &Paths) -> crate::doctor::Finding {
    use crate::doctor::{Finding, Outcome};
    let check = "release origin";
    let (outcome, detail) = match current(paths) {
        Err(e) => (Outcome::Fail, e),
        Ok((_, current)) => {
            let state = OriginFiles::new(paths).load().unwrap_or_default();
            match (&state.failed, state.pending()) {
                (Some(f), _) => (
                    Outcome::Warn,
                    format!(
                        "{}; the announced move to {} failed ({}): {}. It is tried \
                         again every hour; `qd origin check --announced` probes it now",
                        describe(&current),
                        store_words(&f.target),
                        f.at,
                        f.reason
                    ),
                ),
                (None, Some(a)) => (
                    Outcome::Pass,
                    format!(
                        "{}; a move to {} is announced, taken at the service's next round",
                        describe(&current),
                        store_words(a)
                    ),
                ),
                (None, None) => match state.declined_announced() {
                    Some(a) => (
                        Outcome::Pass,
                        format!(
                            "{}; the announced move to {} was gone back from \
                             (declined; `qd origin set --announced` takes it)",
                            describe(&current),
                            store_words(a)
                        ),
                    ),
                    None => (Outcome::Pass, describe(&current)),
                },
            }
        }
    };
    Finding {
        check,
        outcome,
        detail,
    }
}

fn make_private_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_file(path, bytes, 0o600)
}

/// Written whole beside `path`, synced, renamed over it.
fn write_file(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let what = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(what)?;
    }
    let partial = path.with_extension("origin-partial");
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(mode)
        .open(&partial)
        .map_err(what)?;
    f.write_all(bytes).map_err(what)?;
    f.sync_all().map_err(what)?;
    std::fs::rename(&partial, path).map_err(what)?;
    if let Some(dir) = path.parent() {
        sync_dir(dir);
    }
    Ok(())
}

fn remove(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn sync_dir(dir: &Path) {
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
