//! The publisher's commands around installations (decision 0035): the CA
//! in KMS (`ca init`), signing and revoking (`sign-enrolment`, `revoke`),
//! the offline code (`new-installation`), and the records the enrolment
//! service keeps (`installations …`, `token renew`).
//!
//! Settings come from the options, else from the release side's Terraform
//! outputs (`--outputs FILE`, default `~/.config/qsdk/aws.json`, saved with
//! `terraform -chdir=infra/aws output -json`): `region`, `enrolment_table`,
//! `installation_role_arn`, `enrolment_ca_kms_key`, `enrolment_ca_pem`,
//! `enrolment_crl_location`, `enrolment_trust_anchor_arn` (else
//! `trust_anchor_arn`), `releases_bucket`, `enrolment_url`.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use aws_client::client::{Account, Bucket};
use aws_client::dynamodb::Table;
use aws_client::kms::Kms;
use aws_client::query::Iam;
use enrolment::record::{
    check_cidr, month, when, Block, Installation, Issued, Quota, Status, BLOCKED_ALWAYS,
};
use enrolment::store::{modify, Dynamo, Store};
use enrolment::{gate, token};
use rand_core::RngCore;
use serde_json::{json, Value};
use x509_cert::der::DecodePem;

use crate::args::Args;
use crate::pki::{self, Ca, KmsKey};

/// The one-line command an entity runs on its server.
pub const INSTALL_COMMAND: &str = "curl -fsSLO https://github.com/government-data/sdk/releases/latest/download/install-government-data.sh && sudo bash install-government-data.sh";

/// The options, then the saved outputs.
#[derive(Debug)]
pub struct Side<'a> {
    args: &'a Args,
    outputs: Value,
}

impl<'a> Side<'a> {
    /// The outputs of `--outputs FILE`, or of the default file when it is there.
    pub fn new(args: &'a Args) -> Result<Self, String> {
        let file = match args.get("outputs") {
            Some(f) => Some(PathBuf::from(f)),
            None => crate::new_installation::default_outputs(std::env::var_os("HOME").as_deref())
                .ok()
                .filter(|p| p.exists()),
        };
        let outputs = match file {
            Some(f) => serde_json::from_str(&pki::read(&f)?)
                .map_err(|e| format!("{}: not `terraform output -json`: {e}", f.display()))?,
            None => Value::Null,
        };
        Ok(Self { args, outputs })
    }

    /// `--option`, else the output `output`. The trust anchor is the KMS
    /// CA's (`enrolment_trust_anchor_arn`) once Terraform made it.
    pub fn get(&self, option: &str, output: &str) -> Option<String> {
        let read = |name: &str| {
            self.outputs[name]["value"]
                .as_str()
                .map(str::to_string)
                .filter(|v| !v.is_empty())
        };
        self.args.get(option).map(str::to_string).or_else(|| {
            if output == "trust_anchor_arn" {
                read("enrolment_trust_anchor_arn").or_else(|| read(output))
            } else {
                read(output)
            }
        })
    }

    pub fn need(&self, option: &str, output: &str) -> Result<String, String> {
        self.get(option, output).ok_or_else(|| {
            format!("--{option} is required (or the outputs' {output}: --outputs FILE)")
        })
    }

    pub fn region(&self) -> String {
        self.get("region", "region")
            .or_else(|| {
                self.get("trust-anchor-arn", "trust_anchor_arn")
                    .and_then(|a| a.split(':').nth(3).map(str::to_string))
            })
            .unwrap_or_else(|| "us-east-1".into())
    }

    pub fn account(&self) -> Result<Rc<Account>, String> {
        account(&self.region())
    }

    pub fn store(&self) -> Result<Dynamo, String> {
        Ok(Dynamo {
            table: Table::new(self.account()?, &self.need("table", "enrolment_table")?),
        })
    }

    /// The CA: its certificate (`--ca-cert FILE` or the outputs') and its key
    /// (`--ca-key FILE`, or `--kms KEY` / the outputs' KMS key).
    pub fn ca(&self) -> Result<Ca, String> {
        if let Some(key) = self.args.get("ca-key") {
            return Ca::load(Path::new(&self.need("ca-cert", "-")?), Path::new(key));
        }
        let kms = self.need("kms", "enrolment_ca_kms_key")?;
        let signer = Box::new(KmsKey::open(Kms::new(self.account()?, &kms))?);
        match self.args.get("ca-cert") {
            Some(file) => Ca::with_signer(Path::new(file), signer),
            None => Ca::from_pem(&self.need("ca-cert", "enrolment_ca_pem")?, signer),
        }
    }

    /// The installation role's gate, written from the records.
    pub fn write_gate(&self, store: &dyn Store) -> Result<usize, String> {
        let role_arn = self.need("role-arn", "installation_role_arn")?;
        let role = role_arn.rsplit('/').next().unwrap_or_default();
        let all = store.list()?;
        let now = now();
        // The enrolment CA's, whichever CA signs now (--ca-key: the offline one).
        let pem = match (self.outputs["enrolment_ca_pem"]["value"].as_str(), self.args.get("ca-cert")) {
            (Some(pem), _) if !pem.trim().is_empty() => pem.to_string(),
            (_, Some(file)) if self.args.get("ca-key").is_none() => pki::read(Path::new(file))?,
            _ => return Err("the download gate needs the enrolment CA's certificate: the outputs' enrolment_ca_pem (--outputs FILE)".into()),
        };
        let issuer = pki::common_name_of_pem(&pem)?;
        let doc = gate::policy(&all, &month(now), &issuer)?;
        Iam::new(account("us-east-1")?)
            .put_role_policy(role, gate::POLICY_NAME, &doc)
            .map_err(|e| format!("the download gate: {e}"))?;
        Ok(gate::allowed(&doc).len())
    }
}

/// The account the environment's credentials reach: AWS, or the emulator
/// of the development mode, said loudly.
pub fn account(region: &str) -> Result<Rc<Account>, String> {
    let (account, dev) = aws_client::dev::account(
        region,
        Box::new(aws_client::credentials::Environment),
        Box::new(aws_client::http::Https::default()),
    )?;
    if let Some(dev) = dev {
        eprintln!("warning   {}", dev.warning());
    }
    Ok(Rc::new(account))
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Each serial's certificate marked revoked on its installation's record.
fn mark_revoked(
    store: &dyn Store,
    serials: &[x509_cert::serial_number::SerialNumber],
) -> Result<(), String> {
    for serial in serials {
        let hex = pki::serial_hex(serial);
        let Some(id) = store.by_serial(&hex)? else {
            continue;
        };
        modify(store, &id, |i| {
            let mut changed = false;
            for c in i.certificates.iter_mut().filter(|c| c.serial == hex) {
                changed |= c.revoked_at.is_none();
                c.revoked_at.get_or_insert(now());
            }
            Ok(changed)
        })?;
        eprintln!("recorded  {hex} revoked on {id}");
    }
    Ok(())
}

/// `ca init`: the CA certificate, self-signed by the KMS key (or a key file).
pub fn ca_init(args: &Args) -> Result<(), String> {
    let side = Side::new(args)?;
    let out = PathBuf::from(args.required("out")?);
    if out.exists() {
        return Err(format!("{} exists: the CA is made once", out.display()));
    }
    let signer: Box<dyn pki::CaSigner> = match args.get("ca-key") {
        Some(file) => Box::new(pki::LocalKey(pki::signing_key_from_pem(&pki::read(
            Path::new(file),
        )?)?)),
        None => Box::new(KmsKey::open(Kms::new(
            side.account()?,
            &side.need("kms", "enrolment_ca_kms_key")?,
        ))?),
    };
    let days = args
        .get("days")
        .map(str::parse)
        .transpose()
        .map_err(|_| "--days is a number of days")?
        .unwrap_or(crate::ca::DEFAULT_DAYS);
    let name = args.get("name").unwrap_or("government-data enrolment CA");
    let pem = crate::ca::init(signer.as_ref(), name, days)?;
    pki::write_replacing(&out, pem.as_bytes())?;
    let cert = x509_cert::Certificate::from_pem(pem.as_bytes()).map_err(|e| e.to_string())?;
    eprintln!(
        "certificate {} (CN={name}, {days} days, until {})",
        out.display(),
        cert.tbs_certificate.validity.not_after
    );
    eprintln!(
        "Give it to Terraform as enrolment_ca_pem (file(\"{}\")) and apply again.",
        out.display()
    );
    Ok(())
}

/// `sign-enrolment`: a request signed by hand (offline installs); recorded
/// on the installation when the records are reachable.
pub fn sign_enrolment(args: &Args) -> Result<(), String> {
    let side = Side::new(args)?;
    let ca = side.ca()?;
    let days = args
        .get("days")
        .map(str::parse::<u32>)
        .transpose()
        .map_err(|_| "--days is a number of days".to_string())?;
    let days = crate::sign::days_or_default(&ca, days);
    let request = pki::read(Path::new(args.one("a certificate request")?))?;
    let signed = crate::sign::sign(&ca, &request, days)?;
    match args.get("out").map(PathBuf::from) {
        Some(out) => {
            pki::write_replacing(&out, signed.certificate_pem.as_bytes())?;
            eprintln!("certificate  {}", pki::path(&out));
        }
        None => print!("{}", signed.certificate_pem),
    }
    eprintln!("installation {}", signed.installation);
    eprintln!(
        "serial       {} (keep it: `revoke` takes it)",
        signed.serial
    );
    if side.get("table", "enrolment_table").is_some() {
        let store = side.store()?;
        if store.get(&signed.installation)?.is_some() {
            modify(&store, &signed.installation, |i| {
                i.status = Status::Issued;
                i.certificates.push(Issued {
                    at: now(),
                    from: String::new(),
                    serial: signed.serial.clone(),
                    key_sha256: signed.key_sha256.clone(),
                    not_after: signed.not_after,
                    certificate_pem: signed.certificate_pem.clone(),
                    ..Issued::default()
                });
                Ok(true)
            })?;
            store.put_serial(&signed.serial, &signed.installation)?;
            let n = side.write_gate(&store)?;
            eprintln!("recorded     on the installation; the download gate lets {n} in");
        }
    }
    Ok(())
}

/// Where the CRL is kept: a file, or `s3://bucket/key`.
fn crl_read(side: &Side<'_>, place: &str) -> Result<Option<String>, String> {
    match place.strip_prefix("s3://") {
        Some(rest) => {
            let (bucket, key) = rest.split_once('/').ok_or("--crl s3://BUCKET/KEY")?;
            Bucket::new(side.account()?, bucket)
                .get_if_exists(key)
                .map_err(|e| e.to_string())?
                .map(|b| String::from_utf8(b).map_err(|_| "the CRL is not text".to_string()))
                .transpose()
        }
        None => {
            let f = Path::new(place);
            f.exists().then(|| pki::read(f)).transpose()
        }
    }
}

fn crl_write(side: &Side<'_>, place: &str, pem: &str) -> Result<(), String> {
    match place.strip_prefix("s3://") {
        Some(rest) => {
            let (bucket, key) = rest.split_once('/').ok_or("--crl s3://BUCKET/KEY")?;
            Bucket::new(side.account()?, bucket)
                .put(key, pem.as_bytes().to_vec(), "application/pkix-crl")
                .map_err(|e| e.to_string())
        }
        None => pki::write_replacing(Path::new(place), pem.as_bytes()),
    }
}

/// `revoke`: certificates added to the CRL (signed by the CA), the CRL
/// imported into Roles Anywhere; with `--installation`, every certificate
/// of the installation, its token voided and the gate written.
pub fn revoke(args: &Args) -> Result<(), String> {
    use crate::revoke::{next_crl_many, parse_serial, upload, Uploaded};
    let side = Side::new(args)?;
    let ca = side.ca()?;
    // The offline CA (--ca-key) has the base trust anchor, the KMS CA its own.
    let trust_anchor = match (args.get("trust-anchor-arn"), args.get("ca-key")) {
        (None, Some(_)) => side.outputs["trust_anchor_arn"]["value"]
            .as_str()
            .map(str::to_string)
            .ok_or("--trust-anchor-arn is required (or the outputs' trust_anchor_arn)")?,
        _ => side.need("trust-anchor-arn", "trust_anchor_arn")?,
    };
    let mut installation = None;
    let serials = match (
        args.get("serial"),
        args.get("certificate"),
        args.get("installation"),
    ) {
        (Some(hex), None, None) => vec![parse_serial(hex)?],
        (None, Some(file), None) => {
            let pem = pki::read(Path::new(file))?;
            let cert = x509_cert::Certificate::from_pem(pem.as_bytes())
                .map_err(|e| format!("{file} is not a PEM certificate: {e}"))?;
            if cert.tbs_certificate.issuer != *ca.subject() {
                return Err(format!("{file} was not issued by this CA"));
            }
            vec![cert.tbs_certificate.serial_number]
        }
        (None, None, Some(id)) => {
            let store = side.store()?;
            let (i, _) = store
                .get(id)?
                .ok_or_else(|| format!("no installation {id}"))?;
            installation = Some((store, i.id.clone(), i.token_sha256.clone()));
            i.certificates
                .iter()
                .map(|c| parse_serial(&c.serial))
                .collect::<Result<Vec<_>, _>>()?
        }
        _ => return Err("give one of --serial, --certificate, --installation".into()),
    };
    // The record and the gate first: the downloads stop at once, whatever
    // happens to the CRL after.
    if let Some((store, id, token)) = installation {
        let reason = args
            .get("reason")
            .unwrap_or("revoked by the publisher")
            .to_string();
        modify(&store, &id, |i| {
            i.status = Status::Revoked;
            i.revoked_at = Some(now());
            for c in &mut i.certificates {
                c.revoked_at.get_or_insert(now());
            }
            i.token_sha256.clear();
            i.note = Some(match &i.note {
                Some(n) => format!("{n}; {reason}"),
                None => reason.clone(),
            });
            Ok(true)
        })?;
        if !token.is_empty() {
            store.delete_token(&token)?;
        }
        let n = side.write_gate(&store)?;
        eprintln!("installation {id} revoked; the download gate lets {n} in");
    } else if side.get("table", "enrolment_table").is_some() {
        // A serial revoked alone renews nothing more (/v1/renew reads it).
        mark_revoked(&side.store()?, &serials)?;
    }
    if !serials.is_empty() {
        let place = match side.get("crl", "enrolment_crl_location") {
            Some(p) => p,
            None => crate::revoke::default_crl(std::env::var_os("HOME").as_deref())?
                .display()
                .to_string(),
        };
        let previous = crl_read(&side, &place)?;
        let next = next_crl_many(&ca, previous.as_deref(), &serials, SystemTime::now())?;
        crl_write(&side, &place, &next.pem)?;
        for s in &serials {
            eprintln!("serial    {}", pki::serial_hex(s));
        }
        eprintln!(
            "crl       {place} (number {}, {} revoked)",
            next.number,
            next.serials.len()
        );
        let ra = aws_client::rolesanywhere::RolesAnywhere::new(side.account()?);
        let name = args.get("name").unwrap_or("installations");
        match upload(&ra, name, &trust_anchor, &next.pem)
            .map_err(|e| format!("Roles Anywhere: {e}"))?
        {
            Uploaded::Imported(id) => eprintln!("imported  CRL {name} ({id}), enabled"),
            Uploaded::Updated(id) => eprintln!("updated   CRL {name} ({id}), enabled"),
        }
    }
    eprintln!("The installation gets no new credentials from now on; those it holds last up to an hour (the gate refuses its downloads at once).");
    Ok(())
}

fn new_token_text() -> String {
    let mut random = [0u8; 12];
    rand_core::OsRng.fill_bytes(&mut random);
    token::new_token(random)
}

fn token_days(args: &Args) -> Result<i64, String> {
    let days = args
        .get("token-days")
        .or(args.get("days"))
        .map(str::parse::<i64>)
        .transpose()
        .map_err(|_| "--token-days is a number of days")?
        .unwrap_or(7);
    if !(1..=30).contains(&days) {
        return Err("--token-days is 1 to 30".into());
    }
    Ok(days)
}

/// Write the token to `--token-file OUT` (0600, refused when it exists).
fn token_file(args: &Args, token: &str) -> Result<(), String> {
    if let Some(out) = args.get("token-file") {
        pki::write_private(Path::new(out), format!("{token}\n").as_bytes())?;
        eprintln!("token file   {out} (0600: send it, then delete it)");
    }
    Ok(())
}

/// `new-installation`: the fallback for an installation the publisher makes
/// (offline, or an entity that cannot register): its code, and with the
/// records reachable, its record and a one-time token.
pub fn new_installation(args: &Args) -> Result<(), String> {
    use crate::new_installation::{make, Request};
    // The development mode (decision 0023) never takes the real outputs'
    // default: its code is for the emulator's outputs file.
    let dev = aws_client::dev::DevEndpoint::from_env()?;
    if let Some(dev) = &dev {
        eprintln!("warning   {}", dev.warning());
        if args.get("outputs").is_none() {
            return Err(format!(
                "--outputs is required while {} is set: the emulator's outputs file",
                aws_client::dev::VARIABLE
            ));
        }
    }
    let side = Side::new(args)?;
    let entity = args.required("entity")?.trim().to_string();
    if !(2..=120).contains(&entity.chars().count())
        || entity.contains(['"', '\\'])
        || entity.chars().any(char::is_control)
    {
        return Err("--entity is 2 to 120 characters, no quotes or backslashes".into());
    }
    let contact = args.get("contact").map(|c| c.trim().to_ascii_lowercase());
    if let Some(c) = &contact {
        enrolment::service::check_email(c)?;
    }
    let outputs = match args.get("outputs") {
        Some(f) => pki::read(Path::new(f))?,
        None => pki::read(&crate::new_installation::default_outputs(
            std::env::var_os("HOME").as_deref(),
        )?)?,
    };
    let mut random = [0u8; 10];
    rand_core::OsRng.fill_bytes(&mut random);
    let millis = u64::try_from(now()).unwrap_or(0) * 1000;
    let request = Request {
        domain: args.required("domain")?,
        channel: args.get("channel").unwrap_or("stable"),
        millis,
        random,
    };
    let code = make(&outputs, &request)?;
    let text = code.encode()?;
    if args.get("offline") == Some("yes") || side.get("table", "enrolment_table").is_none() {
        println!("{text}");
        eprintln!(
            "installation {} ({entity}; offline: no record, no token)",
            code.installation
        );
        eprintln!("On the server, as root: install.sh --code <the code> … ; then sign its request with `qsdk sign-enrolment`.");
        return Ok(());
    }
    let store = side.store()?;
    let token = new_token_text();
    let days = token_days(args)?;
    let installation = Installation {
        id: code.installation.clone(),
        entity: entity.clone(),
        contact,
        note: args.get("note").map(str::to_string),
        domain: code.domain.clone(),
        channel: code.channel.clone(),
        code: text.clone(),
        status: Status::Pending,
        created: now(),
        created_by: "qsdk new-installation".into(),
        token_sha256: token::sha256(&token),
        token_expires: now() + days * 86_400,
        uses: Vec::new(),
        certificates: Vec::new(),
        cidrs: Vec::new(),
        quota: Quota::default(),
        blocked: None,
        quota_lifted: None,
        revoked_at: None,
    };
    store.create(&installation)?;
    println!("{token}");
    eprintln!(
        "installation {} ({entity}), token valid until {}",
        installation.id,
        when(installation.token_expires)
    );
    token_file(args, &token)?;
    eprintln!(
        "On the entity's server, as root, with the token in token.txt:\n  {INSTALL_COMMAND} --token-file token.txt"
    );
    eprintln!("Offline instead: install.sh --code {text}");
    Ok(())
}

/// `token renew ID`: a new one-time token (the old one stops working); an
/// issued installation may then enrol a new key (a new server), its old
/// certificate valid until revoked.
pub fn token_renew(args: &Args) -> Result<(), String> {
    let side = Side::new(args)?;
    let store = side.store()?;
    let id = args.one("an installation id")?;
    let token = new_token_text();
    let days = token_days(args)?;
    let mut old = String::new();
    let i = modify(&store, id, |i| {
        if i.status == Status::Revoked {
            return Err(format!("{id} is revoked"));
        }
        old = std::mem::replace(&mut i.token_sha256, token::sha256(&token));
        i.token_expires = now() + days * 86_400;
        i.status = Status::Pending;
        Ok(true)
    })?;
    store.put_token(&i.token_sha256, id)?;
    if !old.is_empty() {
        store.delete_token(&old)?;
    }
    side.write_gate(&store)?;
    println!("{token}");
    eprintln!(
        "installation {id} ({}), token valid until {}",
        i.entity,
        when(i.token_expires)
    );
    if !i.certificates.is_empty() {
        eprintln!("Its downloads wait for the new certificate; the old one stays valid until `qsdk revoke --serial` of it.");
    }
    token_file(args, &token)?;
    eprintln!("On the new server, as root, with the token in token.txt:\n  {INSTALL_COMMAND} --token-file token.txt");
    Ok(())
}

fn line(i: &Installation) -> String {
    let cert = i.current().map_or("-".to_string(), |c| {
        format!("{} {}", &c.serial[..c.serial.len().min(12)], when(c.at))
    });
    let blocked = i
        .blocked
        .as_ref()
        .map_or(String::new(), |b| format!(" blocked({})", b.month));
    format!(
        "{:<30} {:<8}{blocked} {:<28} {:<28} {}",
        i.id,
        i.status.as_str(),
        i.entity.chars().take(28).collect::<String>(),
        i.domain,
        cert
    )
}

fn usage_value(store: &dyn Store, id: &str, m: &str) -> Result<Value, String> {
    let (u, _) = store.usage(id, m)?;
    Ok(json!({
        "month": m,
        "bucket_bytes": u.bucket_bytes,
        "bucket_objects": u.bucket_objects,
        "layers": u.layers,
        "manifests": u.manifests,
        "pulled": u.pulled,
        "addresses": u.addresses,
        "last_seen": u.last_seen,
    }))
}

/// The newest reports' (time, kind, version), newest first.
fn reports(side: &Side<'_>, id: &str) -> Result<Vec<(String, String, String)>, String> {
    let Some(bucket) = side.get("bucket", "releases_bucket") else {
        return Ok(Vec::new());
    };
    let mut keys = Bucket::new(side.account()?, &bucket)
        .list(&format!("reports/{id}/"))
        .map_err(|e| e.to_string())?;
    keys.sort();
    Ok(keys
        .iter()
        .rev()
        .take(5)
        .filter_map(|k| {
            let name = k.rsplit('/').next()?.strip_suffix(".json")?;
            let mut p = name.splitn(3, '-');
            Some((p.next()?.into(), p.next()?.into(), p.next()?.into()))
        })
        .collect())
}

/// `ca init`, `token renew`, `installations …`.
pub fn command(name: &str, args: Vec<String>) -> Result<(), String> {
    let first = args.first().map(String::as_str);
    let rest = args.iter().skip(1).cloned();
    let all = args.iter().cloned();
    match (name, first) {
        ("new-installation", _) => Args::parse(
            all,
            &[
                "domain",
                "channel",
                "outputs",
                "entity",
                "contact",
                "note",
                "table",
                "region",
                "role-arn",
                "token-days",
                "token-file",
                "offline",
            ],
        )
        .and_then(|a| new_installation(&a)),
        ("sign-enrolment", _) => Args::parse(
            all,
            &[
                "ca-cert", "ca-key", "kms", "region", "outputs", "table", "role-arn", "days", "out",
            ],
        )
        .and_then(|a| sign_enrolment(&a)),
        ("revoke", _) => Args::parse(
            all,
            &[
                "ca-cert",
                "ca-key",
                "kms",
                "region",
                "outputs",
                "table",
                "role-arn",
                "crl",
                "trust-anchor-arn",
                "serial",
                "certificate",
                "installation",
                "reason",
                "name",
            ],
        )
        .and_then(|a| revoke(&a)),
        ("ca", Some("init")) => Args::parse(
            rest,
            &["kms", "ca-key", "region", "outputs", "name", "days", "out"],
        )
        .and_then(|a| ca_init(&a)),
        ("token", Some("renew")) => Args::parse(
            rest,
            &[
                "outputs",
                "table",
                "region",
                "role-arn",
                "token-days",
                "token-file",
            ],
        )
        .and_then(|a| token_renew(&a)),
        ("installations", _) => installations(args),
        _ => Err(format!("{name}: see qsdk help")),
    }
}

/// `installations list|show|ips|quota|block|unblock|registration-block|registration-unblock|blocks|gate`.
pub fn installations(args: Vec<String>) -> Result<(), String> {
    let (sub, rest) = args
        .split_first()
        .ok_or("installations needs a subcommand (qsdk help)")?;
    let known = [
        "outputs",
        "table",
        "region",
        "role-arn",
        "bucket",
        "entity",
        "status",
        "json",
        "bucket-gb",
        "layers",
        "reason",
        "email",
        "email-domain",
        "ip",
    ];
    let a = Args::parse(rest.iter().cloned(), &known)?;
    let side = Side::new(&a)?;
    let store = side.store()?;
    match sub.as_str() {
        "list" => list(&store, &a),
        "show" => show(
            &side,
            &store,
            a.one("an installation id")?,
            a.get("json") == Some("yes"),
        ),
        "ips" => ips(&side, &store, &a),
        "quota" => quota(&store, &a),
        "unblock" => {
            let id = a.one("an installation id")?;
            let m = month(now());
            modify(&store, id, |i| {
                if i.blocked.as_ref().is_some_and(|b| b.month == m) {
                    i.quota_lifted = Some(m.clone());
                }
                i.blocked = None;
                Ok(true)
            })?;
            let n = side.write_gate(&store)?;
            eprintln!("{id} unblocked (its quota lifted for {m}); the download gate lets {n} in");
            Ok(())
        }
        "block" => {
            let id = a.one("an installation id")?;
            let reason = a.required("reason")?.to_string();
            modify(&store, id, |i| {
                i.blocked = Some(Block {
                    month: BLOCKED_ALWAYS.into(),
                    reason: reason.clone(),
                    since: now(),
                });
                Ok(true)
            })?;
            let n = side.write_gate(&store)?;
            eprintln!("{id} blocked until `installations unblock`; the download gate lets {n} in");
            Ok(())
        }
        "registration-block" | "registration-unblock" => {
            let (kind, value) = ["email", "email-domain", "ip"]
                .iter()
                .find_map(|k| a.get(k).map(|v| (*k, v.trim().to_ascii_lowercase())))
                .ok_or("give --email, --email-domain or --ip")?;
            let reason = (sub == "registration-block").then(|| {
                a.get("reason")
                    .unwrap_or("blocked by the publisher")
                    .to_string()
            });
            store.set_block(kind, &value, reason.as_deref())?;
            eprintln!(
                "{kind} {value}: {}",
                if reason.is_some() {
                    "may not register"
                } else {
                    "may register again"
                }
            );
            Ok(())
        }
        "blocks" => {
            for (kind, value, reason) in store.blocks()? {
                println!("{kind:<13} {value:<40} {reason}");
            }
            Ok(())
        }
        "gate" => {
            let n = side.write_gate(&store)?;
            eprintln!("the download gate written: {n} installations may download");
            Ok(())
        }
        other => Err(format!("unknown installations subcommand {other:?}")),
    }
}

fn show(side: &Side<'_>, store: &dyn Store, id: &str, as_json: bool) -> Result<(), String> {
    let (i, _) = store
        .get(id)?
        .ok_or_else(|| format!("no installation {id}"))?;
    let now = now();
    let this = month(now);
    let last = month(now - 31 * 86_400);
    let usage = vec![
        usage_value(store, id, &this)?,
        usage_value(store, id, &last)?,
    ];
    let reports = reports(side, id).unwrap_or_default();
    if as_json {
        let mut v = serde_json::to_value(&i).map_err(|e| e.to_string())?;
        v["usage"] = json!(usage);
        v["reports"] = json!(reports);
        println!(
            "{}",
            serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    println!("installation  {}", i.id);
    println!("entity        {}", i.entity);
    println!("contact       {}", i.contact.as_deref().unwrap_or("-"));
    if let Some(n) = &i.note {
        println!("note          {n}");
    }
    println!("domain        {} (channel {})", i.domain, i.channel);
    println!(
        "status        {}{}",
        i.status.as_str(),
        i.blocked.as_ref().map_or(String::new(), |b| format!(
            ", blocked ({}): {}",
            if b.month == BLOCKED_ALWAYS {
                "until lifted"
            } else {
                &b.month
            },
            b.reason
        ))
    );
    println!("created       {} by {}", when(i.created), i.created_by);
    if i.status == Status::Pending {
        println!("token         valid until {}", when(i.token_expires));
    }
    for u in &i.uses {
        println!("token used    {} {} from {}", when(u.at), u.what, u.from);
    }
    for c in &i.certificates {
        println!(
            "certificate   serial {} issued {}{} until {}, key sha256 {}",
            c.serial,
            when(c.at),
            if c.from.is_empty() {
                " (offline)".to_string()
            } else {
                format!(" from {}", c.from)
            },
            when(c.not_after),
            &c.key_sha256[..c.key_sha256.len().min(16)]
        );
        if let Some(previous) = &c.renewal_of {
            println!("              renewal of serial {previous}");
        }
        if let Some(at) = c.revoked_at {
            println!("              revoked {}", when(at));
        }
    }
    let renewals = i
        .certificates
        .iter()
        .filter(|c| c.renewal_of.is_some())
        .count();
    if renewals > 0 {
        println!("renewals      {renewals} (by the agent, with its certificate)");
    }
    println!(
        "downloads from {}",
        if i.cidrs.is_empty() {
            "anywhere".to_string()
        } else {
            i.cidrs.join(", ")
        }
    );
    println!(
        "quota         {} GiB from the bucket, {} layers a month",
        i.quota.bucket_bytes / (1024 * 1024 * 1024),
        i.quota.layers
    );
    print_usage(&usage);
    for (at, kind, version) in &reports {
        println!("report        {at} {kind} {version}");
    }
    Ok(())
}

fn ips(side: &Side<'_>, store: &dyn Store, a: &Args) -> Result<(), String> {
    let [id, action, cidr] = a.positional.as_slice() else {
        return Err("installations ips ID add|remove CIDR".into());
    };
    let cidr = check_cidr(cidr)?;
    let i = modify(store, id, |i| {
        match action.as_str() {
            "add" if !i.cidrs.contains(&cidr) => i.cidrs.push(cidr.clone()),
            "remove" => i.cidrs.retain(|c| *c != cidr),
            "add" => return Ok(false),
            _ => return Err("add or remove".into()),
        }
        Ok(true)
    })?;
    side.write_gate(store)?;
    eprintln!(
        "{id} downloads from: {}",
        if i.cidrs.is_empty() {
            "anywhere".into()
        } else {
            i.cidrs.join(", ")
        }
    );
    Ok(())
}

fn quota(store: &dyn Store, a: &Args) -> Result<(), String> {
    let id = a.one("an installation id")?;
    let gb = a
        .get("bucket-gb")
        .map(str::parse::<u64>)
        .transpose()
        .map_err(|_| "--bucket-gb is a number")?;
    let layers = a
        .get("layers")
        .map(str::parse::<u64>)
        .transpose()
        .map_err(|_| "--layers is a number")?;
    let i = modify(store, id, |i| {
        if let Some(g) = gb {
            i.quota.bucket_bytes = g * 1024 * 1024 * 1024;
        }
        if let Some(l) = layers {
            i.quota.layers = l;
        }
        Ok(gb.is_some() || layers.is_some())
    })?;
    eprintln!(
        "{id}: {} GiB from the bucket, {} layers a month",
        i.quota.bucket_bytes / (1024 * 1024 * 1024),
        i.quota.layers
    );
    Ok(())
}

fn list(store: &dyn Store, a: &Args) -> Result<(), String> {
    let mut all = store.list()?;
    all.sort_by_key(|i| i.created);
    if let Some(e) = a.get("entity") {
        let e = e.to_lowercase();
        all.retain(|i| i.entity.to_lowercase().contains(&e));
    }
    if let Some(s) = a.get("status") {
        all.retain(|i| i.status.as_str() == s);
    }
    if a.get("json") == Some("yes") {
        println!(
            "{}",
            serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    println!(
        "{:<30} {:<8} {:<28} {:<28} certificate",
        "installation", "status", "entity", "domain"
    );
    for i in &all {
        println!("{}", line(i));
    }
    Ok(())
}

fn print_usage(usage: &[Value]) {
    for u in usage {
        println!(
            "usage {}  {} bytes in {} objects, {} manifests, {} layers; last seen {}",
            u["month"].as_str().unwrap_or_default(),
            u["bucket_bytes"],
            u["bucket_objects"],
            u["manifests"],
            u["layers"],
            u["last_seen"]
                .as_i64()
                .filter(|t| *t > 0)
                .map_or("-".into(), when)
        );
        if let Some(a) = u["addresses"].as_object().filter(|a| !a.is_empty()) {
            println!(
                "              from {}",
                a.keys().cloned().collect::<Vec<_>>().join(", ")
            );
        }
        if let Some(p) = u["pulled"].as_array().filter(|p| !p.is_empty()) {
            let p: Vec<&str> = p.iter().filter_map(Value::as_str).collect();
            println!("              pulled {}", p.join(", "));
        }
    }
}
