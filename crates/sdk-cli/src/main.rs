//! `qsdk`, the operator's tool: sign an installation's enrolment, revoke
//! it, publish a platform version (decision 0001). Nothing in it runs on an
//! installation's server: the server enrols with the agent, `qd enrol`
//! (decision 0008).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sdk_cli::args::Args;
use sdk_cli::pki::{self, Ca};

const USAGE: &str = "\
usage: qsdk <command> [options]

The operator's tool, never installed on a server. A server makes its
enrolment key and request with its agent: `qd enrol`.

commands:
  new-installation --domain DOMAIN [--channel stable|patch] [--outputs FILE]
      Make a new installation's code (decision 0018): a generated id
      (qd- and a ULID), the web's DOMAIN, the channel (default stable) and
      the release side from FILE (default ~/.config/qsdk/aws.json), the
      saved `terraform -chdir=infra/aws output -json`. The code goes to
      standard output, alone; the server's installer takes it with
      --code. It is not a secret.
  sign-enrolment --ca-cert FILE --ca-key FILE [--days N] [--out FILE] REQUEST
      By the CA's holder, offline: sign an installation's certificate
      request for N days (default 365, never past the CA's own validity).
      Refused without OU=installation and one CN. The certificate goes to
      FILE or standard output; its serial is printed.
  revoke --ca-cert FILE --ca-key FILE [--crl FILE] --trust-anchor-arn ARN
         (--serial HEX | --certificate FILE) [--name NAME]
      By the CA's holder: add the certificate to the CRL kept in FILE
      (default ~/qd-ca/installations.crl, beside the CA key and backed up
      with it; made if absent), sign it with the CA, and import it into
      Roles Anywhere as the trust anchor's CRL NAME (default
      installations), or update it.
      AWS credentials come from the environment (AWS_ACCESS_KEY_ID...).
  publish --channel stable|patch (--to s3://BUCKET[/PREFIX]|dir:PATH | --bucket NAME)
          [--endpoint URL] --region REGION --kms-key KEY [--index-key FILE]
          [--registry HOST[:PORT][/PATH] [--registry-insecure yes] [--registry-ca FILE]]
          [--scan-threshold SEVERITY] [--scan-allowlist FILE]
          [--scan-report FILE] [--scan enforce|warn|off] VERSION.toml
      From CI (the publish role) or by a person: add the platform version in
      VERSION.toml to index/<channel>.json with the next sequence, once
      every image it names is in the installations' registry by digest
      (ECR's DescribeImages, or with --registry a generic OCI registry's
      manifest, its TLS checked with --registry-ca FILE when private,
      QSDK_REGISTRY_USER and QSDK_REGISTRY_PASSWORD when it needs a
      login; decision 0033) and passes the vulnerability scan (decision
      0031: Trivy, pinned, on every image; a finding at or above SEVERITY,
      default CRITICAL, refuses it unless the allowlist FILE, default
      scan-allowlist.yaml beside VERSION.toml when there is one, names it
      with a statement and an unexpired expired_at; an expired entry
      refuses it too); upload its modules' packages and the scan's report
      (reports/<version>/image-scan.json, also written to --scan-report),
      sign the index with the KMS key (the SHA-256, MessageType=DIGEST) and
      write it with its .sig once the signature verifies with the index key
      (FILE, PEM, or else KMS's public key). The origin written is an S3
      bucket under PREFIX (at AWS, or at --endpoint, any S3-compatible
      service, path style, with QSDK_STORE_ACCESS_KEY_ID and
      QSDK_STORE_SECRET_ACCESS_KEY when set) or a directory tree a static
      HTTPS server serves as it is (dir:PATH). AWS credentials (KMS) come
      from the environment. --scan warn or off only in development mode.
      Refused for a version already in the index, withdrawn or not.
  withdraw --channel stable|patch (--to STORE | --bucket NAME) [--endpoint URL]
           --region REGION --kms-key KEY [--index-key FILE] --reason TEXT [--purge] VERSION
      Take a published VERSION out of the channel (decision 0029): its
      entry stays, marked withdrawn with TEXT and paused, in the next
      signed index. No installation is offered it again, its number is
      never published again, and installations running it are told so
      (qd status, qd doctor, the Updates page) and offered the newest
      version they may take, without waiting for the update window in
      automatic mode. With --purge, its packages that no version still
      offered names are deleted afterwards (run again on a withdrawn
      version, it only purges).
  support --channel stable|patch (--to STORE | --bucket NAME) [--endpoint URL]
          --region REGION --kms-key KEY [--index-key FILE] --until YYYY-MM-DD|none VERSION
      Set VERSION's last supported day (UTC), or clear it with none: from
      the next day installations running it are told it is unsupported
      and to update. It is still offered as a step to newer versions.
  origin move --channel stable|patch (--to STORE | --bucket NAME) [--endpoint URL]
              --region REGION --kms-key KEY [--index-key FILE]
              (--to-url s3://BUCKET[/PREFIX]|https://HOST[:PORT][/PATH]
               [--to-auth roles-anywhere|access-key|mtls|none]
               [--to-region R] [--to-endpoint URL]
               [--to-registry HOST[:PORT][/PATH]] [--to-registry-auth ecr|basic|mtls|none]
               [--to-registry-username USER]
               | --to-bucket NAME --to-region REGION)
              [--to-trust-anchor-arn ARN --to-profile-arn ARN --to-role-arn ARN]
              [--to-index-key FILE] [--note TEXT] [--probe-from STORE|https://…]
              [--skip-probe]
      Announce in the channel's signed index that the release origin moved
      (decisions 0032, 0033): installations probe the new origin (reached
      as --to-auth says, its index verified with --to-index-key, PEM, the
      new origin's key, or the current one, its registry's login) and
      switch to it, keeping the old one to go back to. A move of the AWS
      form (an s3:// bucket without a prefix, Roles Anywhere, the account's
      ECR) is written as moved_to, which every agent since 0032 follows;
      any other as moved_to_origin, which agents before 0033 ignore (they
      need an update first). The new origin's index is read first (from
      --probe-from, else its URL: an S3 bucket with this environment's
      credentials, an HTTPS origin anonymously) and must verify (versions
      offered here and missing there are named); --skip-probe when that
      cannot be read from here (an mTLS-only server). Keep this origin
      serving until every installation has moved. STORE is
      s3://BUCKET[/PREFIX] or dir:PATH, as for publish.
  origin cancel --channel stable|patch (--to STORE | --bucket NAME) [--endpoint URL]
                --region REGION --kms-key KEY [--index-key FILE]
      Take an announced move back. Installations that moved stay there.
  push-images --registry HOST[:PORT][/PATH] IMAGE...
      Push local images to a generic OCI registry under its path (decision
      0033), logged in with QSDK_REGISTRY_USER and QSDK_REGISTRY_PASSWORD
      when set (on standard input, in a configuration removed afterwards);
      print each pinned by the digest the registry answered
      (HOST/PATH/REPO@sha256:...), as VERSION.toml names images. A
      plain-HTTP registry must be one the Docker daemon allows.
  scan [--scan-threshold SEVERITY] [--scan-allowlist FILE] [--scan-report FILE]
       IMAGE...
      The same vulnerability scan on images of this computer's Docker or a
      registry it can read, before a release is made: each IMAGE's counts
      by severity, what blocks; exit 1 when something does. No AWS.

  Trivy runs as its pinned image under Docker (QSDK_TRIVY_IMAGE, by
  digest, replaces it), its database cached in the volume qsdk-trivy-cache
  (QSDK_TRIVY_CACHE: another volume or folder); QSDK_TRIVY=PATH runs a
  Trivy binary instead. In development mode, QSDK_TRIVY_ADD_HOST=NAME:IP
  lets its container resolve the emulator's registry.

  config pack [--repo DIR] [--out DIR] [--repository OWNER/NAME]
              [--platform RANGE] [--check]
      In an entity repository's CI, on its tag (decision 0024): pack its
      configuration release from DIR (default .), a clean checkout whose
      HEAD is tagged v<version.txt>: the files git tracks under catalog/
      and superset/export/ (as dashboards/), checked (allowlist, sizes,
      secrets), described in configuration.yaml, written to DIR (default
      out/) as configuration-<version>.tar.gz and SHA256SUMS. The same tag
      gives the same bytes. The repository defaults to GITHUB_REPOSITORY,
      else the origin remote; the platform range to platform.txt. With
      --check (pull requests): no tag nor clean tree needed, nothing
      written. No AWS.

Development only: with QD_DEV_AWS_ENDPOINT=http://host:port set, publish and
revoke call that AWS emulator (Floci) instead of AWS; new-installation calls
no AWS and takes the emulator's outputs file. Never set it for a real account.";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        return usage("a command is needed");
    };
    let result = match command.as_str() {
        "new-installation" => {
            Args::parse(args, &["domain", "channel", "outputs"]).and_then(|a| new_installation(&a))
        }
        "sign-enrolment" => Args::parse(args, &["ca-cert", "ca-key", "days", "out"])
            .and_then(|a| sign_enrolment(&a)),
        "revoke" => Args::parse(
            args,
            &[
                "ca-cert",
                "ca-key",
                "crl",
                "trust-anchor-arn",
                "serial",
                "certificate",
                "name",
            ],
        )
        .and_then(|a| revoke(&a)),
        "publish" => Args::parse(
            args,
            &[
                "channel",
                "bucket",
                "to",
                "endpoint",
                "region",
                "kms-key",
                "index-key",
                "registry",
                "registry-insecure",
                "registry-ca",
                "scan",
                "scan-threshold",
                "scan-allowlist",
                "scan-report",
            ],
        )
        .and_then(|a| publish(&a)),
        "scan" => Args::parse(args, &["scan-threshold", "scan-allowlist", "scan-report"])
            .and_then(|a| scan_images(&a)),
        "withdraw" => {
            let args: Vec<String> = args.collect();
            let purge = args.iter().any(|a| a == "--purge");
            let rest = args.into_iter().filter(|a| a != "--purge");
            Args::parse(
                rest,
                &[
                    "channel",
                    "bucket",
                    "to",
                    "endpoint",
                    "region",
                    "kms-key",
                    "index-key",
                    "reason",
                ],
            )
            .and_then(|a| withdraw(&a, purge))
        }
        "support" => Args::parse(
            args,
            &[
                "channel",
                "bucket",
                "to",
                "endpoint",
                "region",
                "kms-key",
                "index-key",
                "until",
            ],
        )
        .and_then(|a| support(&a)),
        "config" => config(args.collect()),
        "push-images" => Args::parse(args, &["registry"]).and_then(|a| push_images(&a)),
        "origin" => origin(args.collect()),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        "-V" | "--version" => {
            println!("qsdk {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        other => return usage(&format!("unknown command {other:?}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// `config pack`: the release, or with `--check` only its checks.
fn config(args: Vec<String>) -> Result<(), String> {
    use sdk_cli::config_pack::{pack, write, Request};
    let Some((action, rest)) = args.split_first() else {
        return Err("config needs pack".into());
    };
    if action != "pack" {
        return Err(format!("unknown config action {action:?}: pack"));
    }
    let check = rest.iter().any(|a| a == "--check");
    let rest = rest.iter().filter(|a| *a != "--check").cloned();
    let a = Args::parse(rest, &["repo", "out", "repository", "platform"])?;
    if !a.positional.is_empty() {
        return Err(format!("unexpected {:?}", a.positional));
    }
    let request = Request {
        repo: PathBuf::from(a.get("repo").unwrap_or(".")),
        repository: a.get("repository").map(str::to_string),
        platform: a.get("platform").map(str::to_string),
        check,
    };
    let packed = pack(&request)?;
    let m = &packed.manifest;
    println!("repository  {}", m.repository);
    println!(
        "version     {} ({}, {})",
        m.version, m.source_tag, m.source_commit
    );
    println!("platform    {}", m.platform);
    println!("files       {}", m.files.len());
    if check {
        println!("check       PASS (nothing written)");
        return Ok(());
    }
    let out = request.repo.join(a.get("out").unwrap_or("out"));
    let out = a.get("out").map_or(out, PathBuf::from);
    let (archive, sums) = write(&packed, &out)?;
    println!("archive     {}", archive.display());
    println!("sha256      {}", packed.sha256);
    println!("sums        {}", sums.display());
    Ok(())
}

fn usage(error: &str) -> ExitCode {
    eprintln!("error: {error}\n\n{USAGE}");
    ExitCode::from(2)
}

fn new_installation(args: &Args) -> Result<(), String> {
    use rand_core::RngCore;
    use sdk_cli::new_installation::{default_outputs, make, Request};

    // The development mode (decision 0023) never takes the real outputs'
    // default: its code is for the emulator's outputs file.
    let dev = aws_client::dev::DevEndpoint::from_env()?;
    if let Some(dev) = &dev {
        eprintln!("warning   {}", dev.warning());
    }
    let outputs = match (args.get("outputs"), &dev) {
        (Some(file), _) => PathBuf::from(file),
        (None, Some(_)) => {
            return Err(format!(
                "--outputs is required while {} is set: the emulator's outputs file",
                aws_client::dev::VARIABLE
            ))
        }
        (None, None) => default_outputs(std::env::var_os("HOME").as_deref())?,
    };
    let text = pki::read(&outputs)?;
    let mut random = [0u8; 10];
    rand_core::OsRng.fill_bytes(&mut random);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    let request = Request {
        domain: args.required("domain")?,
        channel: args.get("channel").unwrap_or("stable"),
        millis: u64::try_from(millis).map_err(|e| e.to_string())?,
        random,
    };
    let code = make(&text, &request)?;
    println!("{}", code.encode()?);
    eprintln!("installation {}", code.installation);
    eprintln!(
        "On the server, as root: packaging/install.sh --code <the code> --agent government-data-agent \\\n  \
         --index-key index-key.pem --machine-name NAME [install.sh's other options]"
    );
    Ok(())
}

fn sign_enrolment(args: &Args) -> Result<(), String> {
    let ca = Ca::load(
        Path::new(args.required("ca-cert")?),
        Path::new(args.required("ca-key")?),
    )?;
    let days = args
        .get("days")
        .map(|d| d.parse::<u32>())
        .transpose()
        .map_err(|_| "--days is a number of days".to_string())?;
    let days = sdk_cli::sign::days_or_default(&ca, days);
    let request = pki::read(Path::new(args.one("a certificate request")?))?;
    let signed = sdk_cli::sign::sign(&ca, &request, days)?;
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
    Ok(())
}

fn revoke(args: &Args) -> Result<(), String> {
    use sdk_cli::revoke::{next_crl, parse_serial, upload, Uploaded};
    use x509_cert::der::DecodePem;

    let ca = Ca::load(
        Path::new(args.required("ca-cert")?),
        Path::new(args.required("ca-key")?),
    )?;
    let trust_anchor = args.required("trust-anchor-arn")?;
    let region = trust_anchor
        .split(':')
        .nth(3)
        .filter(|r| !r.is_empty())
        .ok_or("--trust-anchor-arn is not a Roles Anywhere ARN")?;
    let serial = match (args.get("serial"), args.get("certificate")) {
        (Some(hex), None) => parse_serial(hex)?,
        (None, Some(file)) => {
            let pem = pki::read(Path::new(file))?;
            let cert = x509_cert::Certificate::from_pem(pem.as_bytes())
                .map_err(|e| format!("{file} is not a PEM certificate: {e}"))?;
            if cert.tbs_certificate.issuer != *ca.subject() {
                return Err(format!("{file} was not issued by this CA"));
            }
            cert.tbs_certificate.serial_number
        }
        _ => return Err("give --serial or --certificate, one of them".into()),
    };
    let crl_file = match args.get("crl") {
        Some(file) => PathBuf::from(file),
        None => sdk_cli::revoke::default_crl(std::env::var_os("HOME").as_deref())?,
    };
    let previous = crl_file
        .exists()
        .then(|| pki::read(&crl_file))
        .transpose()?;
    let next = next_crl(
        &ca,
        previous.as_deref(),
        &serial,
        std::time::SystemTime::now(),
    )?;
    pki::write_replacing(&crl_file, next.pem.as_bytes())?;
    let listed = if next.already {
        "already listed"
    } else {
        "added"
    };
    eprintln!("serial    {} ({listed})", pki::serial_hex(&serial));
    eprintln!(
        "crl       {} (number {}, {} revoked)",
        pki::path(&crl_file),
        next.number,
        next.serials.len()
    );
    let account = std::rc::Rc::new(dev_account(region)?);
    let ra = aws_client::rolesanywhere::RolesAnywhere::new(account);
    let name = args.get("name").unwrap_or("installations");
    match upload(&ra, name, trust_anchor, &next.pem).map_err(|e| format!("Roles Anywhere: {e}"))? {
        Uploaded::Imported(id) => eprintln!("imported  CRL {name} ({id}), enabled"),
        Uploaded::Updated(id) => eprintln!("updated   CRL {name} ({id}), enabled"),
    }
    eprintln!(
        "The installation gets no new credentials from now on; those it holds last up to an hour."
    );
    Ok(())
}

/// The account the environment's credentials reach: AWS, or the emulator
/// of the development mode (decision 0023), said loudly.
fn dev_account(region: &str) -> Result<aws_client::client::Account, String> {
    let (account, dev) = aws_client::dev::account(
        region,
        Box::new(aws_client::credentials::Environment),
        Box::new(aws_client::http::Https::default()),
    )?;
    if let Some(dev) = dev {
        eprintln!("warning   {}", dev.warning());
    }
    Ok(account)
}

/// The signed index's side of a command: its channel, the account, the
/// KMS key that signs and the key that verifies.
struct Signing {
    channel: index_model::Channel,
    account: std::rc::Rc<aws_client::client::Account>,
    kms: aws_client::kms::Kms,
    key: index_model::IndexKey,
}

fn signing(args: &Args) -> Result<Signing, String> {
    use aws_client::kms::Kms;
    use index_model::{Channel, IndexKey};

    let channel = match args.required("channel")? {
        "stable" => Channel::Stable,
        "patch" => Channel::Patch,
        other => return Err(format!("--channel {other:?}: stable or patch")),
    };
    let account = std::rc::Rc::new(dev_account(args.required("region")?)?);
    let kms = Kms::new(account.clone(), args.required("kms-key")?);
    let key = match args.get("index-key") {
        Some(file) => IndexKey::from_public_key_pem(&pki::read(Path::new(file))?),
        None => {
            let der = kms.public_key().map_err(|e| format!("KMS: {e}"))?;
            IndexKey::from_public_key_der(&der)
        }
    }
    .map_err(|e| e.to_string())?;
    Ok(Signing {
        channel,
        account,
        kms,
        key,
    })
}

fn version_arg(args: &Args) -> Result<semver::Version, String> {
    let v = args.one("a version")?;
    semver::Version::parse(v.trim_start_matches('v')).map_err(|_| format!("{v:?} is not a version"))
}

fn withdraw(args: &Args, purge: bool) -> Result<(), String> {
    let version = version_arg(args)?;
    let reason = args.required("reason")?;
    let s = signing(args)?;
    let store = store(args, &s.account)?;
    let done = sdk_cli::publish::withdraw::withdraw(
        store.as_ref(),
        &s.kms,
        &s.key,
        s.channel,
        &version,
        reason,
        purge,
        chrono::Utc::now(),
    )?;
    match done.sequence {
        Some(n) => eprintln!(
            "index     {} sequence {n}, {version} withdrawn and paused, signed and verified",
            done.index_key
        ),
        None => eprintln!("index     {version} was already withdrawn: unchanged"),
    }
    for p in &done.purged {
        eprintln!("package   {p} (deleted)");
    }
    for p in &done.shared {
        eprintln!("package   {p} (kept: a version still offered names it)");
    }
    if done.offered == 0 {
        eprintln!("warning   no version of the channel is offered now: publish one");
    }
    Ok(())
}

/// `origin move|cancel` (decision 0032).
fn origin(args: Vec<String>) -> Result<(), String> {
    let skip = args.iter().any(|a| a == "--skip-probe");
    let mut rest = args.into_iter().filter(|a| a != "--skip-probe");
    match rest.next().as_deref() {
        Some("move") => Args::parse(
            rest,
            &[
                "channel",
                "bucket",
                "to",
                "endpoint",
                "region",
                "kms-key",
                "index-key",
                "to-url",
                "to-auth",
                "to-registry",
                "to-registry-auth",
                "to-registry-username",
                "to-endpoint",
                "to-bucket",
                "to-region",
                "to-trust-anchor-arn",
                "to-profile-arn",
                "to-role-arn",
                "to-index-key",
                "probe-from",
                "note",
            ],
        )
        .and_then(|a| origin_move(&a, skip)),
        Some("cancel") => Args::parse(
            rest,
            &[
                "channel",
                "bucket",
                "to",
                "endpoint",
                "region",
                "kms-key",
                "index-key",
            ],
        )
        .and_then(|a| origin_cancel(&a)),
        _ => Err("origin needs move or cancel".into()),
    }
}

/// `origin move`: the release origin's move announced in the channel's
/// index (decisions 0032 and 0033), once the new origin's index verifies.
fn origin_move(args: &Args, skip_probe: bool) -> Result<(), String> {
    let s = signing(args)?;
    let store = store(args, &s.account)?;
    let index_key = match args.get("to-index-key") {
        Some(file) => {
            let pem = pki::read(Path::new(file))?;
            index_model::IndexKey::from_public_key_pem(&pem).map_err(|e| e.to_string())?;
            Some(pem)
        }
        None => None,
    };
    let origin = new_origin(args, index_key)?;
    let probe_store: Option<Box<dyn sdk_cli::publish::Store>> = if skip_probe {
        eprintln!("warning   --skip-probe: the new origin's index was not read");
        None
    } else {
        Some(probe_store(args, &origin)?)
    };
    let done = sdk_cli::publish::origin::announce(
        store.as_ref(),
        &s.kms,
        &s.key,
        s.channel,
        origin,
        probe_store.as_deref(),
        chrono::Utc::now(),
    )?;
    if let Some(n) = done.new_sequence {
        eprintln!(
            "new       {} sequence {n}, signature verified",
            done.index_key
        );
    }
    for v in &done.missing {
        eprintln!("warning   {v} is offered here and not listed at the new origin");
    }
    match done.sequence {
        Some(n) => eprintln!(
            "index     {} sequence {n}, move {} announced, signed and verified",
            done.index_key, done.fingerprint
        ),
        None => eprintln!(
            "index     the move {} was already announced: unchanged",
            done.fingerprint
        ),
    }
    Ok(())
}

/// The new origin `origin move` names: `--to-url` and its options, or the
/// AWS form of decision 0032 (`--to-bucket`, `--to-region` and the three
/// ARNs).
fn new_origin(
    args: &Args,
    index_key: Option<String>,
) -> Result<index_model::ReleaseOrigin, String> {
    use index_model::{ReleaseOrigin, RolesAnywhere, AUTH_ROLES_ANYWHERE};
    let url = match (args.get("to-url"), args.get("to-bucket")) {
        (Some(u), None) => u.to_string(),
        (None, Some(b)) => format!("s3://{b}"),
        (Some(_), Some(_)) => return Err("--to-url or --to-bucket, not both".into()),
        (None, None) => return Err("--to-url (or --to-bucket) is required".into()),
    };
    let arns = [
        args.get("to-trust-anchor-arn"),
        args.get("to-profile-arn"),
        args.get("to-role-arn"),
    ];
    let auth = args.get("to-auth").map(str::to_string).unwrap_or_else(|| {
        if arns.iter().any(Option::is_some) {
            AUTH_ROLES_ANYWHERE.into()
        } else {
            "none".into()
        }
    });
    let roles_anywhere = match arns {
        [Some(t), Some(p), Some(r)] => Some(RolesAnywhere {
            trust_anchor_arn: t.into(),
            profile_arn: p.into(),
            role_arn: r.into(),
        }),
        [None, None, None] => None,
        _ => {
            return Err(
                "--to-trust-anchor-arn, --to-profile-arn and --to-role-arn go together".into(),
            )
        }
    };
    let origin = ReleaseOrigin {
        url,
        auth,
        registry: args.get("to-registry").unwrap_or_default().into(),
        registry_auth: args.get("to-registry-auth").unwrap_or_default().into(),
        registry_username: args.get("to-registry-username").unwrap_or_default().into(),
        region: args.get("to-region").map(str::to_string),
        endpoint: args.get("to-endpoint").map(str::to_string),
        roles_anywhere,
        index_key,
        at: String::new(),
        note: args.get("note").unwrap_or_default().trim().into(),
    };
    origin
        .validate()
        .map_err(|e| format!("the new origin: {e}"))?;
    Ok(origin)
}

/// Where the new origin's index is read before announcing it:
/// `--probe-from` (s3://…, dir:…, https://…), else its URL (an S3 bucket
/// with this environment's credentials, or an HTTPS origin read
/// anonymously).
fn probe_store(
    args: &Args,
    origin: &index_model::ReleaseOrigin,
) -> Result<Box<dyn sdk_cli::publish::Store>, String> {
    use sdk_cli::publish::stores::HttpsReader;
    let from = args
        .get("probe-from")
        .map_or_else(|| origin.url.clone(), str::to_string);
    if from.starts_with("https://") {
        return Ok(Box::new(HttpsReader::new(&from)));
    }
    let region = origin
        .region
        .clone()
        .or_else(|| args.get("region").map(str::to_string))
        .unwrap_or_else(|| "us-east-1".into());
    let endpoint = if args.get("probe-from").is_some() {
        args.get("endpoint").map(str::to_string)
    } else {
        origin.endpoint.clone()
    };
    open_store(&from, endpoint.as_deref(), &region, None)
}

/// `origin cancel`: the announced move taken back.
fn origin_cancel(args: &Args) -> Result<(), String> {
    let s = signing(args)?;
    let store = store(args, &s.account)?;
    match sdk_cli::publish::origin::cancel(
        store.as_ref(),
        &s.kms,
        &s.key,
        s.channel,
        chrono::Utc::now(),
    )? {
        Some(n) => {
            eprintln!("index     sequence {n}, no move announced any more, signed and verified")
        }
        None => eprintln!("index     no move was announced: unchanged"),
    }
    Ok(())
}

fn support(args: &Args) -> Result<(), String> {
    let version = version_arg(args)?;
    let until = match args.required("until")? {
        "none" => None,
        day => Some(day),
    };
    let s = signing(args)?;
    let store = store(args, &s.account)?;
    let done = sdk_cli::publish::withdraw::support(
        store.as_ref(),
        &s.kms,
        &s.key,
        s.channel,
        &version,
        until,
        chrono::Utc::now(),
    )?;
    let what = until.map_or("no last day".to_string(), |d| {
        format!("supported until {d}")
    });
    match done {
        Some(n) => eprintln!("index     sequence {n}, {version} {what}, signed and verified"),
        None => eprintln!("index     {version} already {what}: unchanged"),
    }
    Ok(())
}

fn publish(args: &Args) -> Result<(), String> {
    use sdk_cli::publish::images::{OciRegistry, Registry};
    use sdk_cli::publish::scan::Mode;

    let file = Path::new(args.one("a platform version file")?);
    let release = sdk_cli::publish::input::read(file)?;
    let dev = aws_client::dev::DevEndpoint::from_env()?;
    let beside = file
        .parent()
        .unwrap_or(Path::new("."))
        .join("scan-allowlist.yaml");
    let policy = scan_policy(args, Some(beside), dev.is_some())?;
    let Signing {
        channel,
        account,
        kms,
        key,
    } = signing(args)?;
    let mut trivy = trivy(dev.is_some())?;
    // The installations' registry: the account's ECR, or a generic OCI
    // registry (decision 0033) with QSDK_REGISTRY_USER and
    // QSDK_REGISTRY_PASSWORD when it needs a login.
    let registry: Box<dyn Registry> = match args.get("registry") {
        Some(r) => {
            let insecure = yes(args.get("registry-insecure"))?;
            let login = registry_login();
            if policy.mode != Mode::Off {
                let (u, p) = login.clone().unwrap_or_default();
                trivy = trivy.with_registry(&u, &p, insecure);
            }
            let registry = OciRegistry::new(r, login, insecure);
            Box::new(match args.get("registry-ca") {
                Some(f) => registry.with_ca(&std::fs::read(f).map_err(|e| format!("{f}: {e}"))?)?,
                None => registry,
            })
        }
        None => {
            let ecr = aws_client::ecr::Ecr::new(account.clone());
            if policy.mode != Mode::Off {
                // Trivy reads from the registry what the local Docker does not hold.
                let auth = ecr.authorization().map_err(|e| format!("ECR: {e}"))?;
                let insecure = dev.as_ref().is_some_and(|d| d.url().starts_with("http://"));
                trivy = trivy.with_registry(&auth.user, &auth.password, insecure);
            }
            Box::new(ecr)
        }
    };
    if policy.mode == Mode::Off {
        eprintln!("warning   scan      off (development mode): no image is scanned");
    }
    let bucket = store(args, &account)?;
    let version = release.version.version.to_string();
    let report_file = args.get("scan-report").map(Path::new);
    let done = sdk_cli::publish::publish(
        bucket.as_ref(),
        &kms,
        registry.as_ref(),
        sdk_cli::publish::Scanning {
            scanner: &trivy,
            policy: &policy,
            report_file,
        },
        &key,
        channel,
        release,
        chrono::Utc::now(),
    );
    if let Some(file) = report_file.filter(|f| f.exists()) {
        eprintln!("scan      report in {}", file.display());
    }
    let done = done?;
    for w in &done.warnings {
        eprintln!("warning   {w}");
    }
    if let Some(report) = &done.scan {
        print_scan(report);
        eprintln!(
            "scan      report {}",
            sdk_cli::publish::scan::report_key(&version)
        );
    }
    for p in &done.uploaded {
        eprintln!("package   {p} (uploaded)");
    }
    for p in &done.kept {
        eprintln!("package   {p} (already there, same SHA-256)");
    }
    eprintln!("images    every one in the installations' registry");
    eprintln!(
        "index     {} sequence {}, with {version}, signed and verified",
        done.index_key, done.sequence
    );
    Ok(())
}

/// The store a command writes (decision 0033): `--to s3://bucket[/prefix]`
/// or `--to dir:PATH`, or `--bucket NAME` (decision 0001). An S3 store is
/// reached at `--endpoint` (any S3-compatible service, path style) with
/// QSDK_STORE_ACCESS_KEY_ID and QSDK_STORE_SECRET_ACCESS_KEY when set,
/// else the environment's AWS credentials; without it, as `account` (AWS,
/// or the development mode's emulator).
fn store(
    args: &Args,
    account: &std::rc::Rc<aws_client::client::Account>,
) -> Result<Box<dyn sdk_cli::publish::Store>, String> {
    let target = match (args.get("to"), args.get("bucket")) {
        (Some(t), None) => t,
        (None, Some(b)) => b,
        (Some(_), Some(_)) => return Err("--to or --bucket, not both".into()),
        (None, None) => return Err("--to (s3://bucket[/prefix] or dir:PATH) is required".into()),
    };
    let region = args.get("region").unwrap_or("us-east-1");
    let shared = args.get("endpoint").is_none().then(|| account.clone());
    open_store(target, args.get("endpoint"), region, shared)
}

/// A store target opened (see [`store`]); `shared` is the account to use
/// when there is no endpoint (none: the environment's, AWS or the
/// development mode's).
fn open_store(
    target: &str,
    endpoint: Option<&str>,
    region: &str,
    shared: Option<std::rc::Rc<aws_client::client::Account>>,
) -> Result<Box<dyn sdk_cli::publish::Store>, String> {
    use aws_client::client::{Account, Bucket};
    use sdk_cli::publish::stores::{DirStore, Prefixed, Target};
    match Target::parse(target)? {
        Target::Dir(path) => Ok(Box::new(DirStore::new(&path))),
        Target::S3 { bucket, prefix } => {
            let account = match (endpoint, shared) {
                (Some(e), _) => {
                    let endpoint = aws_client::dev::DevEndpoint::parse_named(e, "--endpoint")?;
                    std::rc::Rc::new(
                        Account::new(
                            region,
                            store_credentials(),
                            Box::new(aws_client::http::Https::default()),
                        )
                        .with_endpoint(Some(endpoint)),
                    )
                }
                (None, Some(a)) => a,
                (None, None) => std::rc::Rc::new(dev_account(region)?),
            };
            Ok(Box::new(Prefixed::new(
                Bucket::new(account, &bucket),
                &prefix,
            )))
        }
    }
}

/// An S3-compatible store's own credentials when given apart from AWS's.
fn store_credentials() -> Box<dyn aws_client::credentials::CredentialSource> {
    use aws_client::credentials::{Credentials, Environment, Static};
    match (
        std::env::var("QSDK_STORE_ACCESS_KEY_ID")
            .ok()
            .filter(|v| !v.is_empty()),
        std::env::var("QSDK_STORE_SECRET_ACCESS_KEY")
            .ok()
            .filter(|v| !v.is_empty()),
    ) {
        (Some(id), Some(secret)) => Box::new(Static(Credentials {
            access_key_id: id,
            secret_access_key: secret,
            session_token: None,
            expiration: None,
        })),
        _ => Box::new(Environment),
    }
}

/// A generic registry's login: QSDK_REGISTRY_USER and
/// QSDK_REGISTRY_PASSWORD, or none (anonymous).
fn registry_login() -> Option<(String, String)> {
    let user = std::env::var("QSDK_REGISTRY_USER")
        .ok()
        .filter(|v| !v.is_empty())?;
    let password = std::env::var("QSDK_REGISTRY_PASSWORD").unwrap_or_default();
    Some((user, password))
}

fn yes(v: Option<&str>) -> Result<bool, String> {
    match v {
        None | Some("no" | "false") => Ok(false),
        Some("yes" | "true") => Ok(true),
        Some(other) => Err(format!("{other:?}: yes or no")),
    }
}

/// `push-images`: local images pushed to a generic OCI registry (decision
/// 0033), each printed pinned by the digest the registry answered, as a
/// platform version's file names them.
fn push_images(args: &Args) -> Result<(), String> {
    let registry = args.required("registry")?;
    if args.positional.is_empty() {
        return Err("push-images needs at least one IMAGE".into());
    }
    let pushed = sdk_cli::publish::push::push(
        &sdk_cli::publish::push::DockerCli::default(),
        registry,
        registry_login(),
        &args.positional,
    )?;
    for (local, pinned) in pushed {
        eprintln!("pushed    {local}");
        println!("{pinned}");
    }
    Ok(())
}

/// The scan's policy from the options: `--scan` (enforce; warn and off
/// only in development mode), `--scan-threshold` (CRITICAL) and
/// `--scan-allowlist` (else `default_allowlist` when that file exists).
fn scan_policy(
    args: &Args,
    default_allowlist: Option<PathBuf>,
    dev: bool,
) -> Result<sdk_cli::publish::scan::Policy, String> {
    use sdk_cli::publish::scan::{Allowlist, Mode, Policy, Severity};
    let mode = Mode::parse(args.get("scan").unwrap_or("enforce"))?;
    if mode != Mode::Enforce && !dev {
        return Err("--scan warn or off is for development mode only".into());
    }
    let threshold = Severity::parse(args.get("scan-threshold").unwrap_or("CRITICAL"))?;
    let file = match args.get("scan-allowlist") {
        Some(f) => Some(PathBuf::from(f)),
        None => default_allowlist.filter(|f| f.is_file()),
    };
    let today = chrono::Utc::now().date_naive();
    let allowlist = match &file {
        Some(f) => {
            let text = std::fs::read_to_string(f)
                .map_err(|e| format!("could not read {}: {e}", f.display()))?;
            Allowlist::parse(&text, today).map_err(|e| format!("{}: {e}", f.display()))?
        }
        None => Allowlist::default(),
    };
    if let Some(f) = &file {
        eprintln!(
            "scan      allowlist {} ({} in force, {} expired)",
            f.display(),
            allowlist.entries.len(),
            allowlist.expired.len()
        );
    }
    Ok(Policy {
        mode,
        threshold,
        allowlist,
    })
}

/// Trivy: the binary QSDK_TRIVY, or its pinned image under Docker
/// (QSDK_TRIVY_IMAGE, by digest), its cache QSDK_TRIVY_CACHE. On the
/// host's network in development mode (the emulator's registry).
fn trivy(dev: bool) -> Result<sdk_cli::publish::scan::Trivy, String> {
    use sdk_cli::publish::scan::{Trivy, CACHE_VOLUME, TRIVY_IMAGE};
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    if let Some(program) = var("QSDK_TRIVY") {
        return Ok(Trivy::binary(&program));
    }
    let image = var("QSDK_TRIVY_IMAGE").unwrap_or_else(|| TRIVY_IMAGE.into());
    if !image.contains("@sha256:") {
        return Err(format!(
            "QSDK_TRIVY_IMAGE={image}: the scanner's image is named by digest (REPO@sha256:…)"
        ));
    }
    let cache = var("QSDK_TRIVY_CACHE").unwrap_or_else(|| CACHE_VOLUME.into());
    let socket = PathBuf::from("/var/run/docker.sock");
    let socket = socket.exists().then_some(socket);
    let trivy = Trivy::in_docker(&image, &cache, socket, dev);
    Ok(match var("QSDK_TRIVY_ADD_HOST") {
        Some(host) if dev => trivy.with_host(&host),
        _ => trivy,
    })
}

/// Each image's counts by severity, then what blocks or was let through.
fn print_scan(report: &sdk_cli::publish::scan::Report) {
    for i in &report.images {
        let c = &i.counts;
        eprintln!(
            "scan      {}/{}: critical {} high {} medium {} low {} unknown {}{}",
            i.module,
            i.name,
            c.critical,
            c.high,
            c.medium,
            c.low,
            c.unknown,
            if i.error.is_some() {
                " (not scanned)"
            } else {
                ""
            }
        );
        for a in &i.allowed {
            eprintln!(
                "scan        allowed {} until {}: {}",
                a.vulnerability.id, a.expired_at, a.statement
            );
        }
    }
    for r in report.refusals() {
        eprintln!("scan      BLOCKS  {r}");
    }
}

/// `qsdk scan IMAGE...`: the publication's scan on images given by name.
fn scan_images(args: &Args) -> Result<(), String> {
    use index_model::{Module, Package, PlatformVersion, Rollout};
    if args.positional.is_empty() {
        return Err("scan needs at least one IMAGE".into());
    }
    let policy = scan_policy(args, None, false)?;
    let trivy = trivy(false)?;
    // The images as one version's module `images`, so the report is the
    // publication's own.
    let images = args
        .positional
        .iter()
        .map(|i| (i.clone(), i.clone()))
        .collect();
    let version = PlatformVersion {
        version: semver::Version::new(0, 0, 0),
        upgrade_from: semver::VersionReq::STAR,
        reversible: true,
        urgent: false,
        paused: false,
        rollout: Rollout {
            pilots: Vec::new(),
            percent: 0,
        },
        modules: [(
            "images".to_string(),
            Module {
                version: semver::Version::new(0, 0, 0),
                images,
                package: Package {
                    key: String::new(),
                    sha256: String::new(),
                },
                provides: Vec::new(),
                requires: Vec::new(),
            },
        )]
        .into(),
        notes: String::new(),
        supported_until: None,
        withdrawn: None,
        agent: None,
    };
    let report = sdk_cli::publish::scan::scan(&trivy, &policy, &version, chrono::Utc::now());
    if let Some(file) = args.get("scan-report") {
        let json = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
        std::fs::write(file, json).map_err(|e| format!("could not write {file}: {e}"))?;
    }
    print_scan(&report);
    let refusals = report.refusals();
    if refusals.is_empty() {
        eprintln!(
            "scan      nothing at or above {} blocks",
            policy.threshold.name()
        );
        Ok(())
    } else {
        Err(format!("{} finding(s) block", refusals.len()))
    }
}
