//! `government-data-enrol`, the enrolment service (decision 0035,
//! `docs/enrolment-api.md`). As an AWS Lambda (`AWS_LAMBDA_RUNTIME_API`
//! set): the HTTP API's requests, the CloudTrail log files' notifications
//! and the schedule. Or, for development:
//!
//!   government-data-enrol serve [--listen 127.0.0.1:8787] [--memory] [--trust-forwarded]
//!   government-data-enrol event FILE      (one Lambda event, its answer printed)
//!
//! Settings from the environment: QD_ENROL_TABLE, QD_ENROL_CA_CERT[_FILE],
//! QD_ENROL_CA_KMS_KEY (or QD_ENROL_CA_KEY_FILE in development),
//! QD_ENROL_BUCKET, QD_ENROL_TRUST_ANCHOR_ARN, QD_ENROL_PROFILE_ARN,
//! QD_ENROL_ROLE_ARN, QD_ENROL_INDEX_KEY_SHA256 (or QD_ENROL_INDEX_KEY_PEM),
//! QD_ENROL_CHANNEL,
//! QD_ENROL_MAIL_FROM (SES sender; `log` or unset: written to stderr),
//! QD_ENROL_ALERT_TOPIC, QD_ENROL_GATE (`off`: no IAM), QD_ENROL_CERT_DAYS,
//! AWS_REGION; QD_DEV_AWS_ENDPOINT for the emulator.

mod config;
mod handlers;
mod lambda;
mod local;
mod ports;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let memory = flag("--memory");
    let ctx = match config::Context::from_env(memory) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let outcome = match args.first().map(String::as_str) {
        Some("serve") => local::serve(
            &ctx,
            &value("--listen").unwrap_or_else(|| "127.0.0.1:8787".into()),
            flag("--trust-forwarded"),
        ),
        Some("event") => (|| {
            let file = args.get(1).ok_or("event FILE")?;
            let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            let event = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            println!("{}", lambda::handle(&ctx, &event)?);
            Ok(())
        })(),
        None => match std::env::var("AWS_LAMBDA_RUNTIME_API") {
            Ok(api) => lambda::run(&ctx, &api),
            Err(_) => Err("not in Lambda: give serve or event (see the source's head)".into()),
        },
        Some(other) => Err(format!("unknown command {other}")),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
