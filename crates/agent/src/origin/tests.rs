//! The release origin's move (decision 0032): noted, probed, switched,
//! kept on a failed probe, undone when cut halfway, reverted.

use std::cell::RefCell;

use base64::Engine;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::{EncodePublicKey, LineEnding};
use serde_json::json;

use super::probe::{probe_in, Ask, Probed};
use super::*;
use crate::aws::ecr::RegistryAuth;
use aws_client::fake::{account, FakeAws};

const HELPER: &str =
    "111111111111.dkr.ecr.us-east-1.amazonaws.com/quality-data/tools/busybox@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn agent_toml() -> String {
    format!(
        r#"installation = "inst-0001"
channel = "stable"
helper_image = "{HELPER}"

[aws]
region = "us-east-1"
bucket = "quality-data-releases-111111111111"
trust_anchor_arn = "arn:aws:rolesanywhere:us-east-1:111111111111:trust-anchor/a"
profile_arn = "arn:aws:rolesanywhere:us-east-1:111111111111:profile/p"
role_arn = "arn:aws:iam::111111111111:role/quality-data-installation"

[api]
url = "https://qd-master/api"
connect = "127.0.0.1:443"
"#
    )
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32].into()).unwrap()
}

fn pem(seed: u8) -> String {
    key(seed)
        .verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .unwrap()
}

/// An installation's files under a scratch root: agent.toml, the key
/// pinned (seed 1) and a sequence record.
fn installation(name: &str) -> Paths {
    let root = std::env::temp_dir().join(format!("agent-origin-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = Paths::under(&root);
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(paths.config_file(), agent_toml()).unwrap();
    std::fs::write(paths.index_key(), pem(1)).unwrap();
    std::fs::create_dir_all(paths.index_seen().parent().unwrap()).unwrap();
    std::fs::write(paths.index_seen(), br#"{"stable":41}"#).unwrap();
    paths
}

fn cleanup(paths: &Paths) {
    let _ = std::fs::remove_dir_all(paths.host_root());
}

fn target(key_seed: Option<u8>) -> Origin {
    Origin {
        region: "eu-west-1".into(),
        bucket: "gd-releases-222222222222".into(),
        trust_anchor_arn: "arn:aws:rolesanywhere:eu-west-1:222222222222:trust-anchor/t".into(),
        profile_arn: "arn:aws:rolesanywhere:eu-west-1:222222222222:profile/p".into(),
        role_arn: "arn:aws:iam::222222222222:role/gd-installation".into(),
        index_key: key_seed.map(pem),
        at: "2026-12-10T10:00:00Z".into(),
        note: "new account".into(),
    }
}

fn index_with(moved: Option<&Origin>) -> Index {
    let v = json!({
        "format": 1, "channel": "stable", "sequence": 42,
        "published_at": "2026-12-10T10:00:00Z", "versions": [], "moved_to": moved,
    });
    serde_json::from_value(v).unwrap()
}

/// A prober that answers what it is told and remembers what it probed.
#[derive(Default)]
struct Answer {
    fail: Option<String>,
    probed: RefCell<Vec<String>>,
    pulled: RefCell<u32>,
}

impl Prober for Answer {
    fn probe(&self, target: &Origin) -> Result<Probed, String> {
        self.probed.borrow_mut().push(target.bucket.clone());
        if let Some(why) = &self.fail {
            return Err(why.clone());
        }
        Ok(Probed {
            sequence: 1,
            versions: 1,
            lists_installed: true,
            registry: "222222222222.dkr.ecr.eu-west-1.amazonaws.com".into(),
            auth: RegistryAuth {
                host: "222222222222.dkr.ecr.eu-west-1.amazonaws.com".into(),
                user: "AWS".into(),
                password: "temporary".into(),
            },
            report: "reports/inst-0001/x.json".into(),
            helper_image: "h".into(),
        })
    }
    fn pull_tools(&self, _: &Probed) -> Result<(), String> {
        *self.pulled.borrow_mut() += 1;
        Ok(())
    }
}

fn announce(paths: &Paths, t: &Origin) {
    note_index(paths, &index_with(Some(t)));
}

#[test]
fn an_announced_move_is_noted_and_a_cancelled_one_forgotten() {
    let paths = installation("note");
    let files = OriginFiles::new(&paths);
    announce(&paths, &target(Some(9)));
    assert_eq!(files.load().unwrap().announced, Some(target(Some(9))));
    // The publisher cancelled it.
    note_index(&paths, &index_with(None));
    assert_eq!(files.load().unwrap().announced, None);
    // A move to where the installation already is: nothing to take.
    let (_, here) = current(&paths).unwrap();
    note_index(&paths, &index_with(Some(&here)));
    assert_eq!(files.load().unwrap().announced, None);
    cleanup(&paths);
}

#[test]
fn a_probe_that_fails_keeps_the_origin_and_says_why() {
    let paths = installation("fails");
    let before = std::fs::read_to_string(paths.config_file()).unwrap();
    announce(&paths, &target(Some(9)));
    let prober = Answer {
        fail: Some("the new origin's index/stable.json: 403".into()),
        ..Answer::default()
    };
    let t0 = Utc::now();
    assert!(matches!(round(&paths, &prober, t0), Round::Failed(m) if m.contains("403")));
    // Nothing of the installation changed.
    assert_eq!(
        std::fs::read_to_string(paths.config_file()).unwrap(),
        before
    );
    assert_eq!(std::fs::read_to_string(paths.index_key()).unwrap(), pem(1));
    assert!(paths.index_seen().exists());
    let state = OriginFiles::new(&paths).load().unwrap();
    assert!(state.failed.unwrap().reason.contains("403"));
    assert!(
        state.announced.is_some(),
        "still announced, tried again later"
    );
    assert!(status_lines(&paths).contains("WARN the move"));
    assert_eq!(crate::doctor::Outcome::Warn, doctor(&paths).outcome);
    let r = report(&paths).unwrap();
    assert!(r["failed"]["reason"].as_str().unwrap().contains("403"));
    // Not again within the hour; again after it.
    assert_eq!(
        round(&paths, &prober, t0 + chrono::Duration::minutes(30)),
        Round::Nothing
    );
    assert!(matches!(
        round(&paths, &prober, t0 + chrono::Duration::minutes(61)),
        Round::Failed(_)
    ));
    assert_eq!(prober.probed.borrow().len(), 2);
    // The publisher cancelled it: the failure says nothing any more.
    note_index(&paths, &index_with(None));
    assert_eq!(OriginFiles::new(&paths).load().unwrap().failed, None);
    assert_eq!(crate::doctor::Outcome::Pass, doctor(&paths).outcome);
    cleanup(&paths);
}

#[test]
fn a_probed_move_switches_with_the_old_files_kept() {
    let paths = installation("switch");
    let t = target(Some(9));
    announce(&paths, &t);
    let prober = Answer::default();
    let Round::Switched(moved) = round(&paths, &prober, Utc::now()) else {
        panic!("it should switch");
    };
    assert_eq!(moved.how, ANNOUNCED);
    assert_eq!(*prober.pulled.borrow(), 1, "the helper image pulled");
    let (config, now) = current(&paths).unwrap();
    assert!(now.same_place(&t));
    assert_eq!(
        now.index_key.as_deref(),
        Some(pem(9).as_str()),
        "the key rotated"
    );
    assert!(
        !paths.index_seen().exists(),
        "the new origin counts on its own"
    );
    // The rest of agent.toml kept; the helper image follows the registry.
    assert_eq!(config.installation, "inst-0001");
    assert_eq!(config.api.unwrap().url, "https://qd-master/api");
    assert!(config
        .helper_image
        .unwrap()
        .starts_with("222222222222.dkr.ecr.eu-west-1.amazonaws.com/quality-data/tools/busybox@"));
    let previous = OriginFiles::new(&paths).previous_dir();
    assert_eq!(
        std::fs::read_to_string(previous.join("agent.toml")).unwrap(),
        agent_toml()
    );
    assert_eq!(
        std::fs::read_to_string(previous.join("index-key.pem")).unwrap(),
        pem(1)
    );
    let state = OriginFiles::new(&paths).load().unwrap();
    assert_eq!(state.announced, None);
    assert_eq!(state.failed, None);
    // No ARN reaches the core.
    let r = report(&paths).unwrap().to_string();
    assert!(!r.contains("arn:aws"), "{r}");
    assert!(r.contains("gd-releases-222222222222"));
    // The old index still announcing it: nothing more to do.
    announce(&paths, &t);
    assert_eq!(round(&paths, &prober, Utc::now()), Round::Nothing);
    cleanup(&paths);
}

#[test]
fn a_move_waits_for_an_update_under_way() {
    let paths = installation("busy");
    announce(&paths, &target(None));
    let mut state = updater::state::State::new("1.4.0");
    state.phase = updater::state::Phase::BackingUp {
        target: updater::state::Target {
            version: "1.4.1".into(),
            modules: Default::default(),
            packages: Vec::new(),
            notes: String::new(),
            agent: None,
        },
        request: None,
    };
    state.save(&paths.state_file()).unwrap();
    let prober = Answer::default();
    assert_eq!(round(&paths, &prober, Utc::now()), Round::Waits);
    assert!(prober.probed.borrow().is_empty());
    cleanup(&paths);
}

#[test]
fn revert_goes_back_and_the_service_does_not_take_the_move_again() {
    let paths = installation("revert");
    let t = target(Some(9));
    announce(&paths, &t);
    let prober = Answer::default();
    assert!(matches!(
        round(&paths, &prober, Utc::now()),
        Round::Switched(_)
    ));
    let back = revert(&paths).unwrap();
    assert_eq!(back.how, REVERTED);
    assert_eq!(
        std::fs::read_to_string(paths.config_file()).unwrap(),
        agent_toml()
    );
    assert_eq!(std::fs::read_to_string(paths.index_key()).unwrap(), pem(1));
    assert_eq!(
        std::fs::read_to_string(paths.index_seen()).unwrap(),
        r#"{"stable":41}"#,
        "the old origin's sequence record is back"
    );
    // The old index still announces it: noted as declined, not taken.
    announce(&paths, &t);
    let state = OriginFiles::new(&paths).load().unwrap();
    assert_eq!(state.pending(), None);
    assert!(state.declined_announced().is_some_and(|a| a.same_place(&t)));
    assert_eq!(round(&paths, &prober, Utc::now()), Round::Nothing);
    assert_eq!(prober.probed.borrow().len(), 1);
    assert!(status_lines(&paths).contains("declined (`qd origin set --announced` takes it)"));
    assert!(report(&paths).is_some_and(|r| r.get("pending").is_none()));
    assert_eq!(doctor(&paths).outcome, crate::doctor::Outcome::Pass);
    // `qd origin set --announced` names it.
    let named = super::cli::target(&paths, &["--announced".to_string()]).unwrap();
    assert!(named.same_place(&t));
    // A second revert goes forward again.
    revert(&paths).unwrap();
    assert!(current(&paths).unwrap().1.same_place(&t));
    cleanup(&paths);
}

#[test]
fn revert_without_a_previous_origin_is_refused() {
    let paths = installation("no-previous");
    assert!(revert(&paths)
        .unwrap_err()
        .contains("nothing to go back to"));
    cleanup(&paths);
}

#[test]
fn a_switch_cut_halfway_is_undone_at_the_next_round() {
    let paths = installation("recover");
    let t = target(None);
    announce(&paths, &t);
    // As if the agent died after the copies, the journal and agent.toml,
    // before the state and the journal's removal.
    let files = OriginFiles::new(&paths);
    copy_previous(&files).unwrap();
    std::fs::write(
        files.dir().join("switching.json"),
        br#"{"fingerprint":"f","how":"announced","at":"x"}"#,
    )
    .unwrap();
    let (config, _) = current(&paths).unwrap();
    let half = rewrite_aws(&agent_toml(), &t, &config).unwrap();
    std::fs::write(paths.config_file(), half).unwrap();
    std::fs::remove_file(paths.index_seen()).unwrap();

    assert!(recover(&paths).unwrap());
    assert_eq!(
        std::fs::read_to_string(paths.config_file()).unwrap(),
        agent_toml()
    );
    assert!(paths.index_seen().exists());
    assert!(!files.dir().join("switching.json").exists());
    assert!(files
        .load()
        .unwrap()
        .failed
        .unwrap()
        .reason
        .contains("interrupted"));
    assert!(!recover(&paths).unwrap(), "nothing more to undo");
    cleanup(&paths);
}

#[test]
fn agent_toml_changes_only_the_origin() {
    let config = Config::parse(&agent_toml()).unwrap();
    let mut other_helper = agent_toml();
    other_helper = other_helper.replace(HELPER, "mirror.example:5000/tools/bb@sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    let out = rewrite_aws(&agent_toml(), &target(None), &config).unwrap();
    let original = agent_toml();
    let diff: Vec<_> = original
        .lines()
        .zip(out.lines())
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(
        diff.len(),
        6,
        "five [aws] lines and the helper image: {diff:?}"
    );
    // A helper image outside the old registry stays.
    let c2 = Config::parse(&other_helper).unwrap();
    let out2 = rewrite_aws(&other_helper, &target(None), &c2).unwrap();
    assert!(out2.contains("mirror.example:5000/tools/bb@"));
    // A file without an [aws] key is not guessed at.
    let short = agent_toml().replace("bucket = \"quality-data-releases-111111111111\"\n", "");
    assert!(rewrite_aws(&short, &target(None), &config)
        .unwrap_err()
        .contains("aws.bucket"));
}

#[test]
fn options_replace_the_current_values() {
    let config = Config::parse(&agent_toml()).unwrap();
    let here = of_config(&config, Some(pem(1)));
    let args: Vec<String> = ["--bucket", "other-bucket", "--index-key", "k.pem"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let o = cli::parse_target(here.clone(), &args, |_| Ok(pem(9))).unwrap();
    assert_eq!(o.bucket, "other-bucket");
    assert_eq!(o.region, "us-east-1");
    assert_eq!(o.index_key, Some(pem(9)));
    let none = cli::parse_target(here.clone(), &[], |_| unreachable!()).unwrap();
    assert!(none.same_place(&here) && none.index_key.is_none());
    for bad in [
        vec!["--bucket"],
        vec!["--colour", "x"],
        vec!["--region", "Bad Region"],
    ] {
        let args: Vec<String> = bad.iter().map(|s| s.to_string()).collect();
        assert!(cli::parse_target(here.clone(), &args, |_| Ok(String::new())).is_err());
    }
}

// --- the real probe against a fake AWS ---

fn signed(bytes: &[u8], seed: u8) -> String {
    let s: Signature = key(seed).sign(bytes);
    base64::engine::general_purpose::STANDARD.encode(s.to_der().as_bytes())
}

/// The new origin's bucket serving an index signed by `seed`, and its
/// registry answering for `account`.
fn new_origin(seed: u8, registry_account: &str) -> FakeAws {
    let index = serde_json::to_vec(&json!({
        "format": 1, "channel": "stable", "sequence": 1,
        "published_at": "2026-12-10T10:00:00Z", "versions": [],
    }))
    .unwrap();
    let aws = FakeAws::default();
    aws.answer("GET /index/stable.json", 200, &index);
    aws.answer(
        "GET /index/stable.json.sig",
        200,
        signed(&index, seed).as_bytes(),
    );
    let token = base64::engine::general_purpose::STANDARD.encode("AWS:temporary");
    let body = format!(
        r#"{{"authorizationData":[{{"authorizationToken":"{token}","proxyEndpoint":"https://{registry_account}.dkr.ecr.eu-west-1.amazonaws.com"}}]}}"#
    );
    aws.answer(
        "POST https://api.ecr.us-east-1.amazonaws.com/",
        200,
        body.as_bytes(),
    );
    aws.answer("PUT .json", 200, b"");
    aws
}

fn ask(pinned: &index_model::IndexKey) -> Ask<'_> {
    Ask {
        channel: index_model::Channel::Stable,
        installation: "inst-0001",
        installed: "1.4.0",
        pinned,
        helper_image: HELPER.into(),
    }
}

#[test]
fn the_probe_verifies_the_new_index_with_the_announced_key() {
    let pinned = index_model::IndexKey::from_public_key_pem(&pem(1)).unwrap();
    let aws = new_origin(9, "222222222222");
    let p = probe_in(account(&aws), &ask(&pinned), &target(Some(9))).unwrap();
    assert_eq!(p.sequence, 1);
    assert!(!p.lists_installed);
    assert!(p.report.starts_with("reports/inst-0001/"));
    // Signed by another key than the announced one: refused.
    let aws = new_origin(7, "222222222222");
    let err = probe_in(account(&aws), &ask(&pinned), &target(Some(9))).unwrap_err();
    assert!(
        err.contains("does not verify with the announced key"),
        "{err}"
    );
    // No key announced: the pinned one must verify it.
    let aws = new_origin(9, "222222222222");
    let err = probe_in(account(&aws), &ask(&pinned), &target(None)).unwrap_err();
    assert!(err.contains("pinned key"), "{err}");
    let aws = new_origin(1, "222222222222");
    assert!(probe_in(account(&aws), &ask(&pinned), &target(None)).is_ok());
}

#[test]
fn the_probe_refuses_a_registry_of_another_account_and_a_bucket_it_cannot_read() {
    let pinned = index_model::IndexKey::from_public_key_pem(&pem(1)).unwrap();
    let aws = new_origin(9, "333333333333");
    let err = probe_in(account(&aws), &ask(&pinned), &target(Some(9))).unwrap_err();
    assert!(err.contains("not the account its role names"), "{err}");
    let empty = FakeAws::default();
    let err = probe_in(account(&empty), &ask(&pinned), &target(Some(9))).unwrap_err();
    assert!(err.contains("index/stable.json"), "{err}");
}

#[test]
fn a_switch_forgets_the_old_origins_support_and_asks_the_new_index() {
    let paths = installation("asks-again");
    let mut state = updater::state::State::new("1.4.0");
    state.last_check = Some(Utc::now());
    state.support = Some(updater::state::Support {
        status: updater::state::SupportStatus::Withdrawn,
        until: None,
        reason: "only at the new origin".into(),
        update_to: None,
    });
    state.save(&paths.state_file()).unwrap();
    let t = target(Some(9));
    announce(&paths, &t);
    assert!(matches!(
        round(&paths, &Answer::default(), Utc::now()),
        Round::Switched(_)
    ));
    let after = updater::state::State::load(&paths.state_file())
        .unwrap()
        .unwrap();
    assert_eq!(after.last_check, None, "the next round asks the new index");
    assert_eq!(after.support, None);
    assert_eq!(after.installed_version, "1.4.0");
    cleanup(&paths);
}
