use std::cell::{Cell, RefCell};

use super::*;
use crate::store::Memory;

/// A request is `csr:<cn>:<key>`; a certificate `cert:<n>`.
#[derive(Default)]
struct FakeCa {
    issued: Cell<u32>,
}

impl Issuer for FakeCa {
    fn check(&self, csr: &str) -> Result<(String, String), String> {
        let mut parts = csr.split(':');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("csr"), Some(cn), Some(key)) => Ok((cn.into(), key.into())),
            _ => Err("not a request".into()),
        }
    }
    fn issue(&self, _: &str) -> Result<IssuedCert, String> {
        self.issued.set(self.issued.get() + 1);
        Ok(IssuedCert {
            serial: format!("5{}", self.issued.get()),
            certificate_pem: format!("cert:{}", self.issued.get()),
            not_after: 2_000_000_000,
        })
    }
}

#[derive(Default)]
struct Mails(RefCell<Vec<(String, String)>>);
impl Mailer for Mails {
    fn send(&self, to: &str, _: &str, text: &str) -> Result<(), String> {
        self.0.borrow_mut().push((to.into(), text.into()));
        Ok(())
    }
}

#[derive(Default)]
struct Gates(Cell<u32>);
impl Gate for Gates {
    fn apply(&self, _: &dyn Store, _: i64) -> Result<(), String> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }
}

fn origin() -> Origin {
    Origin {
        region: "us-east-1".into(),
        bucket: "government-data-releases-1".into(),
        trust_anchor_arn: "arn:aws:rolesanywhere:us-east-1:1:trust-anchor/a".into(),
        profile_arn: "arn:aws:rolesanywhere:us-east-1:1:profile/p".into(),
        role_arn: "arn:aws:iam::1:role/government-data-installation".into(),
        channel: "stable".into(),
        index_key_sha256: "a".repeat(64),
    }
}

struct World {
    store: Memory,
    ca: FakeCa,
    mails: Mails,
    gates: Gates,
    counter: Cell<u8>,
}

impl World {
    fn new() -> Self {
        Self {
            store: Memory::default(),
            ca: FakeCa::default(),
            mails: Mails::default(),
            gates: Gates::default(),
            counter: Cell::new(0),
        }
    }
    fn call(&self, path: &str, body: Value, now: i64, ip: &str) -> Answer {
        let random = |b: &mut [u8]| {
            self.counter.set(self.counter.get().wrapping_add(1));
            for (n, x) in b.iter_mut().enumerate() {
                *x = self.counter.get().wrapping_mul(31).wrapping_add(n as u8);
            }
        };
        let s = Service {
            store: &self.store,
            issuer: &self.ca,
            mailer: &self.mails,
            gate: &self.gates,
            origin: origin(),
            limits: Limits::default(),
            random: &random,
        };
        let call = Call { now, ip: ip.into() };
        s.handle(&call, "POST", path, body.to_string().as_bytes())
    }
    /// The code in the last mail.
    fn code(&self) -> String {
        let mails = self.mails.0.borrow();
        let text = &mails.last().unwrap().1;
        text.lines()
            .map(str::trim)
            .find(|l| l.len() == 6 && l.bytes().all(|b| b.is_ascii_digit()))
            .unwrap()
            .to_string()
    }
}

const NOW: i64 = 1_797_292_800;
const IP: &str = "203.0.113.7";

fn register(w: &World) -> String {
    let a = w.call(
        "/v1/register",
        json!({"entity": "Confiar", "email": "TI@Confiar.example", "domain": "calidad.confiar.example"}),
        NOW,
        IP,
    );
    assert_eq!(a.status, 202, "{:?}", a.body);
    assert_eq!(a.body["email"], "t***@confiar.example");
    a.body["registration"].as_str().unwrap().to_string()
}

fn verified(w: &World) -> (String, String) {
    let reg = register(w);
    let a = w.call(
        "/v1/verify",
        json!({"registration": reg, "code": w.code()}),
        NOW + 60,
        IP,
    );
    assert_eq!(a.status, 200, "{:?}", a.body);
    (
        a.body["installation"].as_str().unwrap().into(),
        a.body["token"].as_str().unwrap().into(),
    )
}

#[test]
fn register_verify_redeem_certificate() {
    let w = World::new();
    let (id, token) = verified(&w);
    assert!(id.starts_with("qd-"));
    assert_eq!(w.mails.0.borrow()[0].0, "ti@confiar.example");
    let typed = token.to_lowercase().replace('-', " ");
    let a = w.call(
        "/v1/redeem",
        json!({ "token": typed }),
        NOW + 120,
        "203.0.113.8",
    );
    assert_eq!(a.status, 200, "{:?}", a.body);
    let code = InstallationCode::decode(a.body["code"].as_str().unwrap()).unwrap();
    assert_eq!(code.installation, id);
    assert_eq!(code.domain, "calidad.confiar.example");
    assert_eq!(a.body["index_key_sha256"], "a".repeat(64));
    let csr = format!("csr:{id}:key1");
    let a = w.call(
        "/v1/certificate",
        json!({ "token": token, "csr": csr }),
        NOW + 130,
        IP,
    );
    assert_eq!(a.status, 200, "{:?}", a.body);
    assert_eq!(a.body["certificate"], "cert:1");
    assert_eq!(a.body["serial"], "51");
    assert_eq!(w.gates.0.get(), 1);
    // Same key again (a rerun): the same certificate, nothing signed.
    let again = w.call(
        "/v1/certificate",
        json!({ "token": token, "csr": csr }),
        NOW + 140,
        IP,
    );
    assert_eq!(again.body["certificate"], "cert:1");
    assert_eq!(w.ca.issued.get(), 1);
    // Another key: refused.
    let other = w.call(
        "/v1/certificate",
        json!({ "token": token, "csr": format!("csr:{id}:key2") }),
        NOW + 150,
        IP,
    );
    assert_eq!(
        (other.status, other.body["error"].as_str()),
        (409, Some("token_used"))
    );
    let (i, _) = w.store.get(&id).unwrap().unwrap();
    assert_eq!(i.status, Status::Issued);
    assert_eq!(i.entity, "Confiar");
    assert_eq!(i.contact.as_deref(), Some("ti@confiar.example"));
    assert_eq!(i.cidrs, ["203.0.113.7/32", "203.0.113.8/32"]);
    assert_eq!(
        w.store.by_serial("51").unwrap().as_deref(),
        Some(id.as_str())
    );
    // The log never carries the token.
    assert!(!again.log.to_string().contains(&token));
}

#[test]
fn a_wrong_code_counts_and_five_end_it() {
    let w = World::new();
    let reg = register(&w);
    let good = w.code();
    let wrong = if good == "000000" { "111111" } else { "000000" };
    for left in (1..5).rev() {
        let a = w.call(
            "/v1/verify",
            json!({"registration": reg, "code": wrong}),
            NOW + 1,
            IP,
        );
        assert_eq!((a.status, a.body["tries_left"].as_u64()), (400, Some(left)));
    }
    let a = w.call(
        "/v1/verify",
        json!({"registration": reg, "code": wrong}),
        NOW + 1,
        IP,
    );
    assert_eq!(a.status, 429);
    let a = w.call(
        "/v1/verify",
        json!({"registration": reg, "code": good}),
        NOW + 1,
        IP,
    );
    assert_eq!(
        a.status, 429,
        "the right code after five wrong ones is too late"
    );
}

#[test]
fn a_code_expires_and_is_used_once() {
    let w = World::new();
    let reg = register(&w);
    let a = w.call(
        "/v1/verify",
        json!({"registration": reg, "code": w.code()}),
        NOW + 601,
        IP,
    );
    assert_eq!(a.status, 410);
    let reg = register(&w);
    let code = w.code();
    let spaced = format!("{} {}", &code[..3], &code[3..]);
    assert_eq!(
        w.call(
            "/v1/verify",
            json!({"registration": reg, "code": spaced}),
            NOW + 5,
            IP
        )
        .status,
        200
    );
    assert_eq!(
        w.call(
            "/v1/verify",
            json!({"registration": reg, "code": code}),
            NOW + 6,
            IP
        )
        .status,
        409
    );
    assert_eq!(
        w.call(
            "/v1/verify",
            json!({"registration": "reg-x", "code": code}),
            NOW,
            IP
        )
        .status,
        404
    );
}

#[test]
fn registrations_are_limited_and_blocks_hold() {
    let w = World::new();
    for _ in 0..5 {
        register(&w);
    }
    let a = w.call(
        "/v1/register",
        json!({"entity": "Confiar", "email": "otra@confiar.example", "domain": "x.example"}),
        NOW,
        IP,
    );
    assert_eq!(
        (a.status, a.body["error"].as_str()),
        (429, Some("too_many_registrations"))
    );
    // Next day, another address: fine, until the domain is blocked.
    w.store
        .set_block("email-domain", "spam.example", Some("abuse"))
        .unwrap();
    let a = w.call(
        "/v1/register",
        json!({"entity": "Xy", "email": "a@spam.example", "domain": "x.example"}),
        NOW + 86_400,
        "198.51.100.1",
    );
    assert_eq!((a.status, a.body["reason"].as_str()), (403, Some("abuse")));
    for (body, error) in [
        (
            json!({"entity": "Xy", "email": "nope", "domain": "x.example"}),
            "invalid_email",
        ),
        (
            json!({"entity": "Xy", "email": "a@b.example", "domain": "Bad Domain"}),
            "invalid_domain",
        ),
        (
            json!({"entity": "", "email": "a@b.example", "domain": "x.example"}),
            "invalid_entity",
        ),
        (json!({"email": "a@b.example"}), "invalid_request"),
    ] {
        let a = w.call("/v1/register", body, NOW + 86_400, "198.51.100.2");
        assert_eq!(a.body["error"], error);
    }
}

#[test]
fn bad_tokens_are_refused_and_limited_per_address() {
    let w = World::new();
    let (id, token) = verified(&w);
    let a = w.call(
        "/v1/redeem",
        json!({"token": "QDT-0000-0000-0000-0000-0001"}),
        NOW,
        IP,
    );
    assert_eq!(a.body["error"], "invalid_token");
    let unknown = crate::token::new_token([7; 12]);
    let a = w.call("/v1/redeem", json!({ "token": unknown }), NOW, IP);
    assert_eq!(a.body["error"], "token_unknown");
    for _ in 0..18 {
        w.call("/v1/redeem", json!({ "token": unknown }), NOW, IP);
    }
    let a = w.call("/v1/redeem", json!({ "token": token }), NOW, IP);
    assert_eq!(a.body["error"], "too_many_attempts");
    // Another address is not held back; an expired token is refused.
    let a = w.call(
        "/v1/redeem",
        json!({ "token": token }),
        NOW + 90_000,
        "198.51.100.3",
    );
    assert_eq!(a.body["error"], "token_expired");
    let a = w.call(
        "/v1/certificate",
        json!({ "token": token, "csr": "csr:qd-other:k" }),
        NOW + 100,
        "198.51.100.3",
    );
    assert_eq!(a.body["error"], "invalid_csr");
    modify(&w.store, &id, |i| {
        i.status = Status::Revoked;
        Ok(true)
    })
    .unwrap();
    let a = w.call(
        "/v1/redeem",
        json!({ "token": token }),
        NOW + 100,
        "198.51.100.3",
    );
    assert_eq!(a.body["error"], "installation_revoked");
}

#[test]
fn only_post_and_known_routes() {
    let w = World::new();
    assert_eq!(w.call("/v1/nothing", json!({}), NOW, IP).status, 404);
    let s = Service {
        store: &w.store,
        issuer: &w.ca,
        mailer: &w.mails,
        gate: &w.gates,
        origin: origin(),
        limits: Limits::default(),
        random: &|_: &mut [u8]| {},
    };
    let call = Call {
        now: NOW,
        ip: IP.into(),
    };
    assert_eq!(s.handle(&call, "GET", "/v1/redeem", b"").status, 405);
    assert_eq!(
        s.handle(&call, "POST", "/v1/redeem", b"not json").status,
        400
    );
}
