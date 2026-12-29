//! The configuration's state machine with a fake host: every phase, a
//! crash in each, the checksum and origin refusals, the same version with
//! other bytes, the engine, supersede.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::Write;

use config_model::{hashes, sha256_hex, Manifest, MANIFEST};
use semver::Version;

use super::state::{ConfigPhase, ConfigState, Dashboards};
use super::{advance, apply, round, Applied, Apply, ConfigHost};
use crate::api::configuration::{Answer, Listed, Overview, Submission};

const REPOSITORY: &str = "example-org/example-config";

/// A release's archive: one dataset, its rules and a dashboard, version
/// `version`, with `rule` as its rules file's text.
pub(super) fn archive(version: &str, rule: &str) -> Vec<u8> {
    let mut files: BTreeMap<String, Vec<u8>> = [
        ("catalog/datasets/people.yaml", "dataset: people\n"),
        ("catalog/rules/people/Email.yaml", rule),
        (
            "catalog/sources/core_db.yaml",
            "driver: postgresql\nfields: { database: core }\n",
        ),
        ("catalog/campaigns/first.yaml", "name: First\n"),
        (
            "catalog/schedules/people-weekly.yaml",
            "cron: \"0 5 * * 1\"\n",
        ),
        ("catalog/dimensions.yaml", "completeness: {}\n"),
        ("dashboards/metadata.yaml", "version: 1.0.0\n"),
    ]
    .into_iter()
    .map(|(p, b)| (p.to_string(), b.as_bytes().to_vec()))
    .collect();
    let v = Version::parse(version).unwrap();
    let manifest = Manifest {
        repository: REPOSITORY.into(),
        source_tag: format!("v{v}"),
        version: v,
        source_commit: "ab".repeat(20),
        platform: semver::VersionReq::parse(">=0.1.0, <0.2.0").unwrap(),
        files: hashes(&files).unwrap(),
    };
    files.insert(MANIFEST.into(), manifest.render().into_bytes());
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    for (path, body) in &files {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, path, body.as_slice()).unwrap();
    }
    let mut gz = tar.into_inner().unwrap();
    gz.flush().unwrap();
    gz.finish().unwrap()
}

/// The core as the tests want it: what a `PUT` answers, then what `GET`
/// says of each release.
#[derive(Default)]
pub(super) struct Fake {
    busy_engine: Cell<bool>,
    pub(super) repository: RefCell<Option<String>>,
    pub(super) state: RefCell<ConfigState>,
    kept: RefCell<BTreeMap<String, Vec<u8>>>,
    submitted: RefCell<Vec<Submission>>,
    pub(super) put_answer: RefCell<String>,
    core: RefCell<BTreeMap<String, String>>,
    imported: Cell<u32>,
    reported: Cell<u32>,
    /// A staged release's last dashboards' request, as the core lists it.
    requested: RefCell<Option<String>>,
    /// The step that fails once, as a crash would stop it: `submit`,
    /// `overview`, `import`, `report`, `save`.
    crash: RefCell<Option<&'static str>>,
}

impl Fake {
    pub(super) fn new() -> Self {
        let f = Self::default();
        *f.repository.borrow_mut() = Some(REPOSITORY.into());
        *f.put_answer.borrow_mut() = "applied".into();
        f
    }
    fn crash(&self, at: &'static str) -> Result<(), String> {
        if *self.crash.borrow() == Some(at) {
            *self.crash.borrow_mut() = None;
            return Err(format!("crash at {at}"));
        }
        Ok(())
    }
    fn phase(&self) -> ConfigPhase {
        self.state.borrow().current.as_ref().unwrap().phase
    }
}

impl ConfigHost for Fake {
    fn engine_idle(&self) -> Result<bool, String> {
        Ok(!self.busy_engine.get())
    }
    fn installed_platform(&self) -> Result<Version, String> {
        Ok(Version::new(0, 1, 3))
    }
    fn repository(&self) -> Result<Option<String>, String> {
        Ok(self.repository.borrow().clone())
    }
    fn load(&self) -> Result<ConfigState, String> {
        Ok(self.state.borrow().clone())
    }
    fn save(&self, state: &ConfigState) -> Result<(), String> {
        self.crash("save")?;
        *self.state.borrow_mut() = state.clone();
        Ok(())
    }
    fn keep(&self, version: &str, sha256: &str, bytes: &[u8]) -> Result<(), String> {
        let key = format!("{version}-{sha256}");
        self.kept.borrow_mut().insert(key, bytes.to_vec());
        Ok(())
    }
    fn kept(&self, version: &str, sha256: &str) -> Result<Vec<u8>, String> {
        let key = format!("{version}-{sha256}");
        self.kept
            .borrow()
            .get(&key)
            .cloned()
            .ok_or("not kept".into())
    }
    fn submit(&self, s: &Submission) -> Result<Answer, String> {
        self.crash("submit")?;
        self.submitted.borrow_mut().push(s.clone());
        if s.dry_run {
            return Ok(Answer {
                state: "checked".into(),
                ..Answer::default()
            });
        }
        let state = self.put_answer.borrow().clone();
        let mut core = self.core.borrow_mut();
        // The core supersedes a draft that waits when another comes.
        for (v, st) in core.iter_mut() {
            if st == "pending_approval" && *v != s.version {
                *st = "superseded".into();
            }
        }
        core.insert(format!("{}-{}", s.version, s.sha256), state.clone());
        Ok(Answer {
            state,
            ..Answer::default()
        })
    }
    fn overview(&self) -> Result<Overview, String> {
        self.crash("overview")?;
        let releases = self
            .core
            .borrow()
            .iter()
            .map(|(k, st)| {
                let (version, sha256) = k.split_once('-').unwrap();
                Listed {
                    version: version.into(),
                    sha256: sha256.into(),
                    state: st.clone(),
                    datasets: Vec::new(),
                    main_commit: (st == "applied").then(|| "c0ffee".into()),
                    reason: None,
                    conflicts: Vec::new(),
                    dashboards_requested_at: self.requested.borrow().clone(),
                }
            })
            .collect();
        Ok(Overview {
            releases,
            compatibility: None,
        })
    }
    fn import_dashboards(&self, _version: &str) -> Result<Dashboards, String> {
        self.crash("import")?;
        self.imported.set(self.imported.get() + 1);
        Ok(Dashboards::Imported {
            module: "bi-superset".into(),
            uuids: vec!["00000000-0000-0000-0000-000000000001".into()],
        })
    }
    fn report_dashboards(&self, _v: &str, _s: &str, _d: &Dashboards) -> Result<(), String> {
        self.crash("report")?;
        self.reported.set(self.reported.get() + 1);
        Ok(())
    }
}

fn request<'a>(bytes: &'a [u8], sha: &'a str) -> Apply<'a> {
    Apply {
        bytes,
        sha256: sha,
        operator: "operator",
        dry_run: false,
        staged: false,
    }
}

fn applied(host: &Fake, bytes: &[u8]) -> Result<ConfigPhase, String> {
    let sha = sha256_hex(bytes);
    match apply(host, &request(bytes, &sha))? {
        Applied::Phase(c) => Ok(c.phase),
        Applied::Checked(_) => panic!("not a dry run"),
    }
}

#[test]
fn an_empty_catalog_takes_the_release_and_its_dashboards() {
    let host = Fake::new();
    let bytes = archive("0.1.0", "dataset: people\n");
    assert_eq!(applied(&host, &bytes).unwrap(), ConfigPhase::Done);
    let s = &host.submitted.borrow()[0];
    assert_eq!(
        (s.version.as_str(), s.operator.as_str()),
        ("0.1.0", "operator")
    );
    assert_eq!(s.datasets[0].dataset, "people");
    assert_eq!(s.datasets[0].rules[0].file, "Email.yaml");
    assert_eq!(s.sources.len(), 1, "the declared source goes with it");
    assert_eq!(s.sources[0].name, "core_db");
    assert_eq!(s.campaigns[0].name, "first", "the campaign goes with it");
    assert_eq!(
        s.schedules[0].name, "people-weekly",
        "the schedule goes with it"
    );
    assert_eq!(
        s.documents[0].path, "catalog/dimensions.yaml",
        "the map form's documents go with it"
    );
    assert_eq!((host.imported.get(), host.reported.get()), (1, 1));
    assert!(!host.state.borrow().holds_engine());
}

#[test]
fn a_draft_waits_for_approval_then_the_round_goes_on() {
    let host = Fake::new();
    *host.put_answer.borrow_mut() = "pending_approval".into();
    let bytes = archive("0.2.0", "dataset: people\n");
    assert_eq!(applied(&host, &bytes).unwrap(), ConfigPhase::Approved);
    assert!(
        !host.state.borrow().holds_engine(),
        "approval does not hold the engine"
    );
    assert!(round(&host)
        .unwrap()
        .is_some_and(|c| c.phase == ConfigPhase::Approved));
    for v in host.core.borrow_mut().values_mut() {
        *v = "applied".into();
    }
    let c = round(&host).unwrap().unwrap();
    assert_eq!(c.phase, ConfigPhase::Done);
    assert_eq!(c.main_commit.as_deref(), Some("c0ffee"));
    assert!(
        round(&host).unwrap().is_none(),
        "nothing open: nothing to do"
    );
}

#[test]
fn a_refused_or_discarded_release_ends_there() {
    let host = Fake::new();
    *host.put_answer.borrow_mut() = "refused".into();
    let bytes = archive("0.2.0", "dataset: people\n");
    assert_eq!(applied(&host, &bytes).unwrap(), ConfigPhase::Refused);
    assert_eq!(host.imported.get(), 0);
    let host = Fake::new();
    *host.put_answer.borrow_mut() = "pending_approval".into();
    applied(&host, &bytes).unwrap();
    for v in host.core.borrow_mut().values_mut() {
        *v = "discarded".into();
    }
    assert_eq!(round(&host).unwrap().unwrap().phase, ConfigPhase::Discarded);
}

#[test]
fn a_crash_in_each_step_resumes_at_the_next_round() {
    for at in ["submit", "import", "report", "save"] {
        let host = Fake::new();
        *host.crash.borrow_mut() = Some(at);
        let bytes = archive("0.1.0", "dataset: people\n");
        let first = applied(&host, &bytes);
        assert!(first.is_err(), "{at}: the crash is reported");
        let resumed = if host.state.borrow().current.is_some() {
            round(&host).unwrap().unwrap().phase
        } else {
            // A crash before the first save: the operator applies again.
            applied(&host, &bytes).unwrap()
        };
        assert_eq!(resumed, ConfigPhase::Done, "{at}");
        assert_eq!(host.imported.get(), 1, "{at}: dashboards imported once");
        assert_eq!(host.reported.get(), 1, "{at}");
    }
}

#[test]
fn a_wrong_checksum_is_refused_before_anything() {
    let host = Fake::new();
    let bytes = archive("0.1.0", "dataset: people\n");
    let err = apply(&host, &request(&bytes, &"0".repeat(64))).unwrap_err();
    assert!(err.contains("SHA-256"), "{err}");
    assert!(host.state.borrow().current.is_none());
    assert!(host.submitted.borrow().is_empty());
}

#[test]
fn a_release_from_another_repository_is_refused() {
    let host = Fake::new();
    *host.repository.borrow_mut() = Some("example-org/other-config".into());
    let bytes = archive("0.1.0", "dataset: people\n");
    let err = applied(&host, &bytes).unwrap_err();
    assert!(err.contains("this installation takes example-org/other-config"));
    *host.repository.borrow_mut() = None;
    assert!(applied(&host, &bytes)
        .unwrap_err()
        .contains("qd config init"));
}

#[test]
fn the_same_version_with_other_bytes_is_refused_and_the_same_bytes_are_a_no_op() {
    let host = Fake::new();
    let bytes = archive("0.1.0", "dataset: people\n");
    applied(&host, &bytes).unwrap();
    assert_eq!(applied(&host, &bytes).unwrap(), ConfigPhase::Done);
    assert_eq!(
        host.submitted.borrow().len(),
        1,
        "the same bytes: nothing sent"
    );
    let other = archive("0.1.0", "dataset: people\n# changed\n");
    assert!(applied(&host, &other)
        .unwrap_err()
        .contains("never replaced"));
}

#[test]
fn an_apply_during_a_platform_update_is_refused() {
    let host = Fake::new();
    host.busy_engine.set(true);
    let bytes = archive("0.1.0", "dataset: people\n");
    assert!(applied(&host, &bytes)
        .unwrap_err()
        .contains("platform update is in progress"));
}

#[test]
fn the_engine_is_held_from_received_to_done_but_not_while_waiting() {
    let host = Fake::new();
    *host.crash.borrow_mut() = Some("submit");
    let bytes = archive("0.1.0", "dataset: people\n");
    applied(&host, &bytes).unwrap_err();
    assert_eq!(host.phase(), ConfigPhase::Received);
    assert!(host.state.borrow().holds_engine());
    *host.crash.borrow_mut() = Some("import");
    round(&host).unwrap_err();
    assert_eq!(host.phase(), ConfigPhase::Dashboards);
    assert!(host.state.borrow().holds_engine());
    round(&host).unwrap();
    assert!(!host.state.borrow().holds_engine());
}

#[test]
fn a_new_release_supersedes_one_waiting_for_approval() {
    let host = Fake::new();
    *host.put_answer.borrow_mut() = "pending_approval".into();
    applied(&host, &archive("0.2.0", "dataset: people\n")).unwrap();
    assert_eq!(
        applied(&host, &archive("0.3.0", "dataset: people\n# 3\n")).unwrap(),
        ConfigPhase::Approved
    );
    let current = host.state.borrow().current.clone().unwrap();
    assert_eq!(current.version, "0.3.0");
    let core = host.core.borrow();
    assert!(core
        .iter()
        .any(|(k, v)| k.starts_with("0.2.0-") && v == "superseded"));
}

#[test]
fn a_release_being_applied_is_not_overtaken() {
    let host = Fake::new();
    *host.crash.borrow_mut() = Some("import");
    applied(&host, &archive("0.1.0", "dataset: people\n")).unwrap_err();
    let err = applied(&host, &archive("0.2.0", "dataset: people\n# 2\n")).unwrap_err();
    assert!(err.contains("release 0.1.0 is being applied"), "{err}");
}

#[test]
fn a_staged_release_holds_nothing_and_imports_dashboards_when_a_stage_asks() {
    let host = Fake::new();
    *host.put_answer.borrow_mut() = "staged".into();
    let bytes = archive("0.1.0", "dataset: people\n");
    let sha = sha256_hex(&bytes);
    let staged = Apply {
        staged: true,
        ..request(&bytes, &sha)
    };
    let Applied::Phase(c) = apply(&host, &staged).unwrap() else {
        panic!("not a dry run")
    };
    assert_eq!(c.phase, ConfigPhase::Staged);
    let s = &host.submitted.borrow()[0];
    assert!(s.staged);
    assert_eq!(s.dashboards, 1, "its dashboards counted for the page");
    assert!(
        !host.state.borrow().holds_engine(),
        "a staged release holds nothing"
    );
    // A round with no request: nothing imported.
    round(&host).unwrap();
    assert_eq!(host.imported.get(), 0);
    // A stage asks: imported once, the core told; the same request again
    // imports nothing more.
    *host.requested.borrow_mut() = Some("2026-12-28T10:00:00.000000Z".into());
    round(&host).unwrap();
    round(&host).unwrap();
    assert_eq!((host.imported.get(), host.reported.get()), (1, 1));
    // Every item loaded: still followed (an undone stage may ask again).
    host.core
        .borrow_mut()
        .values_mut()
        .for_each(|st| *st = "applied".into());
    round(&host).unwrap();
    assert_eq!(host.phase(), ConfigPhase::Staged);
    *host.requested.borrow_mut() = Some("2026-12-28T11:00:00.000000Z".into());
    round(&host).unwrap();
    assert_eq!(host.imported.get(), 2);
    // Superseded by a newer release: it ends.
    host.core
        .borrow_mut()
        .values_mut()
        .for_each(|st| *st = "superseded".into());
    round(&host).unwrap();
    assert_eq!(host.phase(), ConfigPhase::Superseded);
}

#[test]
fn a_dry_run_asks_the_core_and_writes_nothing() {
    let host = Fake::new();
    let bytes = archive("0.1.0", "dataset: people\n");
    let sha = sha256_hex(&bytes);
    let dry = Apply {
        dry_run: true,
        ..request(&bytes, &sha)
    };
    assert!(matches!(apply(&host, &dry).unwrap(), Applied::Checked(_)));
    assert!(host.submitted.borrow()[0].dry_run);
    assert_eq!(*host.state.borrow(), ConfigState::default());
    assert!(host.kept.borrow().is_empty());
    assert!(advance(&host).is_err(), "no release to advance");
}

#[test]
fn a_damaged_archive_is_refused() {
    let host = Fake::new();
    let mut bytes = archive("0.1.0", "dataset: people\n");
    let n = bytes.len();
    bytes.truncate(n / 2);
    assert!(applied(&host, &bytes).is_err());
}

#[test]
fn a_dashboards_module_added_again_gets_the_last_release_s_dashboards_again() {
    let bi = module_manifest::Manifest::parse(
        "name: bi-superset\nversion: 1.0.0\nconfiguration: { consumes: dashboards, service: config, path: /run/c }\n",
    )
    .unwrap();
    let other = module_manifest::Manifest::parse("name: docs\nversion: 1.0.0\n").unwrap();
    let host = Fake::new();
    // No release applied: nothing to do.
    assert_eq!(super::dashboards_after_add(&host, Some(&bi)), None);
    *host.state.borrow_mut() = ConfigState {
        current: Some(super::state::Current {
            version: "0.1.0".into(),
            sha256: "ab".repeat(32),
            repository: REPOSITORY.into(),
            source_tag: "v0.1.0".into(),
            source_commit: "c".into(),
            operator: "root".into(),
            phase: ConfigPhase::Done,
            detail: String::new(),
            main_commit: None,
            dashboards: Some(Dashboards::Imported {
                module: "bi-superset".into(),
                uuids: vec![],
            }),
            reported: true,
            staged: false,
            dashboards_request: None,
        }),
        received: BTreeMap::new(),
    };
    // A module that imports no dashboards: nothing.
    assert_eq!(super::dashboards_after_add(&host, Some(&other)), None);
    assert_eq!(host.imported.get(), 0);
    let line = super::dashboards_after_add(&host, Some(&bi)).unwrap();
    assert!(
        line.contains("imported again into bi-superset (1 objects)"),
        "{line}"
    );
    assert_eq!((host.imported.get(), host.reported.get()), (1, 1));
    let kept = host.state.borrow().current.clone().unwrap();
    assert_eq!(kept.phase, ConfigPhase::Done);
    assert!(
        matches!(kept.dashboards, Some(Dashboards::Imported { ref uuids, .. }) if uuids.len() == 1)
    );
    // A failed import says so; the state keeps what it had.
    *host.crash.borrow_mut() = Some("import");
    let line = super::dashboards_after_add(&host, Some(&bi)).unwrap();
    assert!(
        line.contains("importing them again failed (crash at import)"),
        "{line}"
    );
    assert_eq!(host.imported.get(), 1);
}
