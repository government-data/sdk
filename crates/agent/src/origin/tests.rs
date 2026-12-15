//! The release origin's move (decisions 0032 and 0033): noted, probed,
//! switched, kept on a failed probe, undone when cut halfway, reverted; in
//! the AWS form and the generic one.

use std::cell::RefCell;

use base64::Engine;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::{EncodePublicKey, LineEnding};
use serde_json::json;

use super::probe::{probe_in, Ask, Probed};
use super::*;
use crate::source::images::{EcrSource, OciSource, PullCredential};
use crate::source::store::{HttpsStore, S3Store};
use aws_client::client::Bucket;
use aws_client::ecr::Ecr;
use aws_client::fake::{account, FakeAws};

const HELPER: &str =
    "111111111111.dkr.ecr.us-east-1.amazonaws.com/government-data/tools/busybox@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn agent_toml() -> String {
    format!(
        r#"installation = "inst-0001"
channel = "stable"
helper_image = "{HELPER}"

[aws]
region = "us-east-1"
bucket = "government-data-releases-111111111111"
trust_anchor_arn = "arn:aws:rolesanywhere:us-east-1:111111111111:trust-anchor/a"
profile_arn = "arn:aws:rolesanywhere:us-east-1:111111111111:profile/p"
role_arn = "arn:aws:iam::111111111111:role/government-data-installation"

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

fn target(key_seed: Option<u8>) -> ReleaseOrigin {
    ReleaseOrigin::from_legacy(&legacy_target(key_seed))
}

/// An HTTPS origin and a generic registry (decision 0033).
fn https_target(key_seed: Option<u8>) -> ReleaseOrigin {
    ReleaseOrigin {
        url: "https://releases.example.org/qd".into(),
        auth: "mtls".into(),
        registry: "registry.example.org:5000/qd".into(),
        registry_auth: "basic".into(),
        registry_username: "puller".into(),
        region: None,
        endpoint: None,
        roles_anywhere: None,
        index_key: key_seed.map(pem),
        at: "2026-12-10T12:00:00Z".into(),
        note: "off AWS".into(),
    }
}

fn legacy_target(key_seed: Option<u8>) -> Origin {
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

/// An index announcing `moved`: in the AWS form when it is one (as `qsdk`
/// writes it), else in the generic form.
fn index_with(moved: Option<&ReleaseOrigin>) -> Index {
    let legacy = moved.and_then(ReleaseOrigin::legacy);
    let generic = moved.filter(|_| legacy.is_none());
    let v = json!({
        "format": 1, "channel": "stable", "sequence": 42,
        "published_at": "2026-12-10T10:00:00Z", "versions": [], "moved_to": legacy,
        "moved_to_origin": generic,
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
    fn probe(&self, target: &ReleaseOrigin) -> Result<Probed, String> {
        self.probed.borrow_mut().push(target.url.clone());
        if let Some(why) = &self.fail {
            return Err(why.clone());
        }
        Ok(Probed {
            sequence: 1,
            versions: 1,
            lists_installed: true,
            registry: "222222222222.dkr.ecr.eu-west-1.amazonaws.com".into(),
            registry_kind: "ecr",
            auth: PullCredential {
                registry: "222222222222.dkr.ecr.eu-west-1.amazonaws.com".into(),
                login: Some(("AWS".into(), "temporary".into())),
                expires_at: None,
                client: None,
                ca: None,
            },
            report: Some("reports/inst-0001/x.json".into()),
            helper_image: "h".into(),
        })
    }
    fn pull_tools(&self, _: &Probed) -> Result<(), String> {
        *self.pulled.borrow_mut() += 1;
        Ok(())
    }
}

fn announce(paths: &Paths, t: &ReleaseOrigin) {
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
    // Written in the new form; the rest of agent.toml kept; the helper
    // image follows the registry.
    assert!(!config.legacy_aws);
    let text = std::fs::read_to_string(paths.config_file()).unwrap();
    assert!(
        text.contains("[origin]") && !text.contains("[aws]"),
        "{text}"
    );
    assert_eq!(config.installation, "inst-0001");
    assert_eq!(config.api.unwrap().url, "https://qd-master/api");
    assert!(config.helper_image.unwrap().starts_with(
        "222222222222.dkr.ecr.eu-west-1.amazonaws.com/government-data/tools/busybox@"
    ));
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
    // By hand too: `origin set`, `origin revert` and `renew` are refused.
    let refused = super::refuse_during_update(&paths).unwrap_err();
    assert!(refused.contains("backing_up"), "{refused}");
    let out = super::cli::run(&paths, &["revert".to_string()]).unwrap_err();
    assert!(out.contains("an update is under way"), "{out}");
    cleanup(&paths);
}

#[test]
fn a_prepared_or_idle_update_lets_a_move_by_hand_go_on() {
    let paths = installation("prepared");
    assert_eq!(super::update_under_way(&paths), None);
    let state = updater::state::State::new("1.4.0");
    state.save(&paths.state_file()).unwrap();
    assert_eq!(super::update_under_way(&paths), None);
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
    let (named, _) = super::cli::target(&paths, &["--announced".to_string()]).unwrap();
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
    let half = rewrite_origin(&agent_toml(), &t, &config, None).unwrap();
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
    let out = rewrite_origin(&agent_toml(), &target(None), &config, None).unwrap();
    let c = Config::parse(&out).unwrap();
    assert!(!c.legacy_aws);
    assert!(c.origin.release_origin(None).same_place(&target(None)));
    assert_eq!(c.installation, config.installation);
    assert_eq!(c.api, config.api);
    let original = agent_toml();
    let kept: Vec<_> = original
        .lines()
        .filter(|l| out.lines().any(|o| o == *l))
        .collect::<Vec<_>>();
    assert!(kept.contains(&"[api]") && kept.contains(&"installation = \"inst-0001\""));
    assert!(c.helper_image.unwrap().starts_with(
        "222222222222.dkr.ecr.eu-west-1.amazonaws.com/government-data/tools/busybox@"
    ));
    // A helper image outside the old registry stays.
    let other = agent_toml().replace(
        HELPER,
        "mirror.example:5000/tools/bb@sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    );
    let c2 = Config::parse(&other).unwrap();
    let out2 = rewrite_origin(&other, &https_target(None), &c2, None).unwrap();
    assert!(out2.contains("mirror.example:5000/tools/bb@"));
    // To a generic registry the default image's prefix follows.
    let out3 = rewrite_origin(&agent_toml(), &https_target(None), &config, None).unwrap();
    let c3 = Config::parse(&out3).unwrap();
    assert!(c3
        .helper_image
        .unwrap()
        .starts_with("registry.example.org:5000/qd/tools/busybox@"));
    assert_eq!(c3.origin.url, "https://releases.example.org/qd");
    // A CA file given; a value agent.toml cannot keep is refused.
    let out4 = rewrite_origin(
        &agent_toml(),
        &https_target(None),
        &config,
        Some(&Some("/etc/government-data/origin/ca.pem".into())),
    )
    .unwrap();
    assert!(out4.contains("ca_file = \"/etc/government-data/origin/ca.pem\""));
    let mut bad = https_target(None);
    bad.note = String::new();
    bad.registry_username = "pu\"ller".into();
    assert!(rewrite_origin(&agent_toml(), &bad, &config, None).is_err());
}

#[test]
fn options_replace_the_current_values() {
    let config = Config::parse(&agent_toml()).unwrap();
    let here = of_config(&config, Some(pem(1)));
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let (o, _) = cli::parse_target(
        here.clone(),
        &args(&["--bucket", "other-bucket", "--index-key", "k.pem"]),
        |_| Ok(pem(9)),
    )
    .unwrap();
    assert_eq!(o.url, "s3://other-bucket");
    assert_eq!(o.region.as_deref(), Some("us-east-1"));
    assert_eq!(o.index_key, Some(pem(9)));
    let (none, _) = cli::parse_target(here.clone(), &[], |_| unreachable!()).unwrap();
    assert!(none.same_place(&here) && none.index_key.is_none());
    // To HTTPS with mTLS and a basic registry: the ARNs and region go.
    let pw = std::env::temp_dir().join(format!("agent-origin-pw-{}", std::process::id()));
    std::fs::write(&pw, "s3cret\n").unwrap();
    let (h, given) = cli::parse_target(
        here.clone(),
        &args(&[
            "--url",
            "https://releases.example.org/qd",
            "--auth",
            "mtls",
            "--registry",
            "registry.example.org:5000/qd",
            "--registry-auth",
            "basic",
            "--registry-username",
            "puller",
            "--registry-password-file",
            pw.to_str().unwrap(),
            "--ca-file",
            "/etc/ca.pem",
        ]),
        |_| unreachable!(),
    )
    .unwrap();
    std::fs::remove_file(&pw).unwrap();
    assert!(h.same_place(&https_target(None)), "{h:?}");
    assert_eq!(h.region, None);
    assert_eq!(h.roles_anywhere, None);
    assert_eq!(given.secrets.registry_password.as_deref(), Some("s3cret"));
    assert_eq!(given.ca_file, Some(Some("/etc/ca.pem".into())));
    // And back to the account's ECR.
    let (back, _) = cli::parse_target(
        h,
        &args(&[
            "--url",
            "s3://government-data-releases-111111111111",
            "--auth",
            "roles-anywhere",
            "--region",
            "us-east-1",
            "--registry",
            "ecr",
            "--trust-anchor-arn",
            "arn:aws:rolesanywhere:us-east-1:111111111111:trust-anchor/a",
            "--profile-arn",
            "arn:aws:rolesanywhere:us-east-1:111111111111:profile/p",
            "--role-arn",
            "arn:aws:iam::111111111111:role/government-data-installation",
        ]),
        |_| unreachable!(),
    )
    .unwrap();
    assert!(back.same_place(&here));
    for bad in [
        vec!["--bucket"],
        vec!["--colour", "x"],
        vec!["--region", "Bad Region"],
        vec!["--url", "https://x.example/qd"],
        vec!["--auth", "mtls"],
    ] {
        assert!(
            cli::parse_target(here.clone(), &args(&bad), |_| Ok(String::new())).is_err(),
            "{bad:?}"
        );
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

fn s3(aws: &FakeAws) -> S3Store {
    S3Store::new(Bucket::new(account(aws), "gd"), "gd", "")
}

fn ecr(aws: &FakeAws) -> EcrSource {
    EcrSource {
        ecr: Ecr::new(account(aws)),
        ca: None,
    }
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
    let p = probe_in(&s3(&aws), &ecr(&aws), &ask(&pinned), &target(Some(9))).unwrap();
    assert_eq!(p.sequence, 1);
    assert!(!p.lists_installed);
    assert!(p.report.unwrap().starts_with("reports/inst-0001/"));
    // Signed by another key than the announced one: refused.
    let aws = new_origin(7, "222222222222");
    let err = probe_in(&s3(&aws), &ecr(&aws), &ask(&pinned), &target(Some(9))).unwrap_err();
    assert!(
        err.contains("does not verify with the announced key"),
        "{err}"
    );
    // No key announced: the pinned one must verify it.
    let aws = new_origin(9, "222222222222");
    let err = probe_in(&s3(&aws), &ecr(&aws), &ask(&pinned), &target(None)).unwrap_err();
    assert!(err.contains("pinned key"), "{err}");
    let aws = new_origin(1, "222222222222");
    assert!(probe_in(&s3(&aws), &ecr(&aws), &ask(&pinned), &target(None)).is_ok());
}

#[test]
fn the_probe_refuses_a_registry_of_another_account_and_a_bucket_it_cannot_read() {
    let pinned = index_model::IndexKey::from_public_key_pem(&pem(1)).unwrap();
    let aws = new_origin(9, "333333333333");
    let err = probe_in(&s3(&aws), &ecr(&aws), &ask(&pinned), &target(Some(9))).unwrap_err();
    assert!(err.contains("not the account its role names"), "{err}");
    let empty = FakeAws::default();
    let err = probe_in(&s3(&empty), &ecr(&empty), &ask(&pinned), &target(Some(9))).unwrap_err();
    assert!(err.contains("index/stable.json"), "{err}");
}

// --- the generic form (decision 0033) ---

#[test]
fn a_generic_move_switches_with_its_secrets_and_reverts_to_the_aws_form() {
    let paths = installation("generic");
    let t = https_target(Some(9));
    announce(&paths, &t);
    let state = OriginFiles::new(&paths).load().unwrap();
    assert_eq!(state.announced.as_ref(), Some(&t));
    // By hand, as `qd origin set` does, with the registry's password.
    let given = Given {
        secrets: crate::source::secrets::Secrets {
            access_key: None,
            registry_password: Some("s3cret".into()),
        },
        ca_file: Some(Some("/etc/government-data/origin/ca.pem".into())),
    };
    let moved = switch_given(&paths, &t, BY_HAND, &given).unwrap();
    assert_eq!(moved.to.url, t.url);
    let (config, now) = current(&paths).unwrap();
    assert!(now.same_place(&t));
    assert_eq!(config.origin.registry_username, "puller");
    assert_eq!(
        config.origin.ca_file.as_deref(),
        Some(std::path::Path::new("/etc/government-data/origin/ca.pem"))
    );
    let pw = crate::source::secrets::registry_password_file(&paths);
    assert_eq!(std::fs::read_to_string(&pw).unwrap(), "s3cret\n");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&pw).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // Shown and reported without a secret: url, auth, registry.
    let r = report(&paths).unwrap();
    assert_eq!(r["current"]["url"], "https://releases.example.org/qd");
    assert_eq!(r["current"]["auth"], "mtls");
    assert_eq!(r["current"]["registry"], "registry.example.org:5000/qd");
    assert_eq!(r["current"]["registry_auth"], "basic");
    assert!(r["current"].get("bucket").is_none());
    assert_eq!(
        r["moved"]["from"]["bucket"],
        "government-data-releases-111111111111"
    );
    let shown = format!("{}{}", r, cli::show(&paths).unwrap());
    assert!(
        !shown.contains("s3cret") && !shown.contains("arn:aws"),
        "{shown}"
    );
    // Back: the [aws] file as it was, the password file gone again.
    revert(&paths).unwrap();
    assert_eq!(
        std::fs::read_to_string(paths.config_file()).unwrap(),
        agent_toml()
    );
    assert!(!pw.exists(), "it did not exist before the move");
    // And forward again: the password comes back with the rest.
    revert(&paths).unwrap();
    assert_eq!(std::fs::read_to_string(&pw).unwrap(), "s3cret\n");
    cleanup(&paths);
}

/// A state file written by an agent of decision 0032 (the AWS form) is
/// read, and a move it declined stays declined.
#[test]
fn a_state_file_of_the_aws_form_is_read() {
    let paths = installation("state-0032");
    let old = legacy_target(Some(9));
    let fp = old.fingerprint();
    let json = serde_json::json!({
        "announced": old,
        "moved": {"fingerprint": "f", "at": "t", "how": "announced", "from": old, "to": old},
        "failed": {"fingerprint": "f", "at": "t", "reason": "r", "target": old},
        "declined": [fp],
    });
    let files = OriginFiles::new(&paths);
    std::fs::create_dir_all(files.dir()).unwrap();
    std::fs::write(files.state_file(), json.to_string()).unwrap();
    let state = files.load().unwrap();
    assert_eq!(state.announced, Some(target(Some(9))));
    assert_eq!(state.moved.unwrap().to, target(Some(9)));
    assert_eq!(target(Some(9)).fingerprint(), fp);
    // The same move announced again: declined.
    announce(&paths, &target(Some(9)));
    let prober = Answer::default();
    assert_eq!(round(&paths, &prober, Utc::now()), Round::Nothing);
    cleanup(&paths);
}

/// An HTTPS origin probed: its index verified whatever the transport, no
/// report (read-only), an anonymous registry.
#[test]
fn an_https_origin_is_probed_without_a_report_and_a_tampered_index_is_refused() {
    let pinned = index_model::IndexKey::from_public_key_pem(&pem(1)).unwrap();
    let index = serde_json::to_vec(&json!({
        "format": 1, "channel": "stable", "sequence": 3,
        "published_at": "2026-12-10T10:00:00Z", "versions": [],
    }))
    .unwrap();
    let serve = |body: &[u8], sig: &str| {
        let fake = FakeAws::default();
        fake.answer("GET /qd/index/stable.json", 200, body);
        fake.answer("GET /qd/index/stable.json.sig", 200, sig.as_bytes());
        HttpsStore {
            base: "https://releases.example.org/qd".into(),
            transport: Box::new(fake),
        }
    };
    let mut t = https_target(Some(9));
    t.registry_auth = String::new();
    t.registry_username = String::new();
    let anon = OciSource {
        registry: t.registry.clone(),
        login: None,
        client: None,
        ca: None,
    };
    let p = probe_in(&serve(&index, &signed(&index, 9)), &anon, &ask(&pinned), &t).unwrap();
    assert_eq!(p.sequence, 3);
    assert_eq!(p.report, None);
    assert_eq!(p.registry_kind, "none");
    let mut tampered = index.clone();
    let at = tampered.len() - 2;
    tampered[at] = b' ';
    let err = probe_in(
        &serve(&tampered, &signed(&index, 9)),
        &anon,
        &ask(&pinned),
        &t,
    )
    .unwrap_err();
    assert!(err.contains("does not verify"), "{err}");
    // A move that cannot be used is refused before anything is read.
    let mut bad = t.clone();
    bad.auth = "roles-anywhere".into();
    assert!(probe_in(
        &serve(&index, &signed(&index, 9)),
        &anon,
        &ask(&pinned),
        &bad
    )
    .is_err());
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

/// An [aws] installation given a CA file for the same origin (to follow a
/// later move to a store under a private CA): taken, its sequence record
/// kept; the same origin with no new CA file is still refused; revert puts
/// the [aws] file back.
#[test]
fn the_same_origin_takes_a_ca_file_and_keeps_its_sequence() {
    let paths = installation("same-ca");
    let (_, here) = current(&paths).unwrap();
    let err = switch_given(&paths, &here, BY_HAND, &Given::default()).unwrap_err();
    assert!(err.contains("already uses"), "{err}");
    let given = Given {
        ca_file: Some(Some("/etc/government-data/https-ca.pem".into())),
        ..Given::default()
    };
    switch_given(&paths, &here, BY_HAND, &given).unwrap();
    let (config, now) = current(&paths).unwrap();
    assert!(now.same_place(&here));
    assert_eq!(
        config.origin.ca_file.as_deref(),
        Some(std::path::Path::new("/etc/government-data/https-ca.pem"))
    );
    assert_eq!(
        std::fs::read_to_string(paths.index_seen()).unwrap(),
        r#"{"stable":41}"#,
        "the same index: its sequence record kept"
    );
    // The same CA file again: nothing to do.
    let err = switch_given(&paths, &here, BY_HAND, &given).unwrap_err();
    assert!(err.contains("already uses"), "{err}");
    revert(&paths).unwrap();
    assert_eq!(
        std::fs::read_to_string(paths.config_file()).unwrap(),
        agent_toml()
    );
    cleanup(&paths);
}
