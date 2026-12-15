//! `government-data-agent check`: the release origin end to end, as the
//! installation sees it, changing nothing an update uses. It reaches the
//! origin's store (the enrolment certificate traded or presented, an
//! access key, or nothing), reads and verifies the signed index, says what
//! it offers, asks the registry for its credential and writes one report of
//! kind `check` under `reports/<installation>/` when the store takes
//! reports (an S3 origin with credentials). It pulls no
//! image and publishes nothing; with `download`, it also downloads each
//! package of the offer and keeps it only when its SHA-256 is the index's,
//! as an update's preparation does.

use chrono::Utc;
use updater::engine::CloudError;
use updater::state::State;

use crate::aws::cloud::AwsCloud;
use crate::aws::index::{channel_name, offer};
use crate::aws::reports::{Report, FORMAT};
use crate::config::Config;
use crate::host::Cloud;
use crate::paths::Paths;

/// Each step's result, printed as it goes; the first failure ends it.
pub fn run(paths: &Paths, installed: Option<&str>, download: bool) -> Result<(), String> {
    let config = Config::load(&paths.config_file())?;
    println!("settings        {}", paths.config_file().display());
    let cloud = AwsCloud::from_config(&config, paths)?;
    let channel = channel_name(config.channel);

    println!(
        "origin          {}",
        crate::origin::describe_settings(&config, paths)
    );
    let index = cloud.index.read(cloud.store.as_ref()).map_err(|e| {
        let m = cloud_error(e);
        // Without s3:ListBucket a missing index is a 403 too.
        let hint = if m.contains(": 403") {
            "\n  If the bucket has no signed index yet, a platform version must be published \
             first (decision 0001 step 6, `publish`); for this check, \
             tools/verify/agent-aws.sh signs a test index with KMS."
        } else {
            ""
        };
        format!("index/{channel}.json: {m}{hint}")
    })?;
    println!(
        "index           index/{channel}.json, sequence {}, {} versions, signature verified with the pinned key",
        index.sequence,
        index.versions.len()
    );

    if let Some(o) = &index.announced_move() {
        println!(
            "moved           the index announces a move of the release origin to {}: the service \
             probes it and follows it (qd origin show, qd origin check --announced)",
            crate::origin::describe(o)
        );
    }

    let installed = match installed {
        Some(v) => v.to_string(),
        None => State::load(&paths.state_file())?
            .map_or_else(|| "0.0.0".to_string(), |s| s.installed_version),
    };
    let today = Utc::now().date_naive().to_string();
    let o = offer(&index, &installed, &config.installation, &today).map_err(cloud_error)?;
    if let Some(s) = &o.support {
        println!("support         {}", s.describe(&installed));
    }
    if o.version == installed {
        println!("offer           none newer than {installed}");
    } else {
        let modules: Vec<_> = o.modules.keys().map(String::as_str).collect();
        println!(
            "offer           {} from {installed}: {}",
            o.version,
            modules.join(", ")
        );
    }

    if download {
        for p in &o.packages {
            let path = cloud
                .download_package(&o, p)
                .map_err(|e| format!("package of {}: {e}", p.module))?;
            println!(
                "package         {} {}, SHA-256 verified, kept at {}",
                p.module,
                p.key,
                path.display()
            );
        }
    }

    let auth = cloud
        .images
        .credential()
        .map_err(|e| format!("registry: {e}"))?;
    println!(
        "registry        {} ({})",
        auth.registry,
        match (cloud.images.kind(), &auth.login) {
            ("ecr", _) => "temporary credential received",
            (_, Some(_)) => "user and password",
            ("mtls", _) => "the enrolment certificate is presented",
            _ => "anonymous",
        }
    );

    let report = Report {
        format: FORMAT,
        installation: &config.installation,
        channel: Some(crate::aws::index::channel_name(config.channel)),
        agent: env!("CARGO_PKG_VERSION"),
        kind: "check",
        version: &installed,
        from: &installed,
        at: Utc::now(),
        detail: "",
        module: None,
    };
    match report
        .write(cloud.store.as_ref())
        .map_err(|e| format!("report: {e}"))?
    {
        Some(key) => println!("report          {key}"),
        None => println!("report          none: the origin is read-only"),
    }
    Ok(())
}

fn cloud_error(e: CloudError) -> String {
    match e {
        CloudError::Rejected(m) => format!("refused: {m}"),
        CloudError::Network(m) => format!("not reached: {m}"),
    }
}
