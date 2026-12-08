use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use super::*;

fn mail() -> ModuleMail {
    ModuleMail {
        host: "smtp.example.org".into(),
        port: 587,
        security: "starttls".into(),
        username: "alerts".into(),
        password: "s3cret".into(),
        from_address: "alerts@example.org".into(),
        from_name: "Government Data".into(),
        alert_emails: vec!["ops@example.org".into(), "it@example.org".into()],
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("agent-mail-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn me() -> u32 {
    std::fs::metadata(".").unwrap().uid()
}

#[test]
fn the_lines_name_the_server_and_the_mailboxes_never_the_password() {
    let lines = env_lines(
        &mail(),
        Path::new("/opt/qd/observability/secrets/mail-password"),
    )
    .unwrap();
    let get = |k: &str| {
        lines
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(get("QD_MAIL_HOST"), Some("smtp.example.org:587"));
    assert_eq!(
        get("QD_MAIL_ALERT_EMAILS"),
        Some("ops@example.org;it@example.org")
    );
    assert_eq!(get("QD_MAIL_SECURITY"), Some("starttls"));
    assert!(lines.iter().all(|(_, v)| !v.contains("s3cret")));
    assert!(!format!("{:?}", mail()).contains("s3cret"));
}

#[test]
fn a_new_password_changes_the_revision() {
    let file = Path::new("/x");
    let rev = |m: &ModuleMail| {
        env_lines(m, file)
            .unwrap()
            .into_iter()
            .find(|(k, _)| k == "QD_MAIL_REVISION")
            .unwrap()
            .1
    };
    let mut other = mail();
    other.password = "another".into();
    assert_ne!(rev(&mail()), rev(&other));
    assert_eq!(rev(&mail()), rev(&mail()));
}

#[test]
fn a_quote_or_an_unknown_security_is_refused() {
    let mut m = mail();
    m.from_name = "O'Brien".into();
    assert!(env_lines(&m, Path::new("/x")).is_err());
    let mut m = mail();
    m.security = "ssl".into();
    assert!(env_lines(&m, Path::new("/x")).is_err());
}

#[test]
fn the_env_keeps_the_other_lines_and_says_when_it_changed() {
    let dir = scratch("env");
    let env = dir.join(".env");
    std::fs::write(
        &env,
        "IMAGE_GRAFANA=g\nQD_MAIL_HOST='old:25'\nGF_SMTP_USER=me\n",
    )
    .unwrap();
    let lines = env_lines(&mail(), Path::new("/x")).unwrap();
    assert!(write_env(&env, &lines).unwrap());
    let text = std::fs::read_to_string(&env).unwrap();
    assert!(
        text.starts_with("IMAGE_GRAFANA=g\nGF_SMTP_USER=me\nQD_MAIL_ENABLED='true'\n"),
        "{text}"
    );
    assert!(text.contains("QD_MAIL_HOST='smtp.example.org:587'\n"));
    assert!(!text.contains("old:25"));
    assert_eq!(
        std::fs::metadata(&env).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        !write_env(&env, &lines).unwrap(),
        "the same lines: unchanged"
    );
    assert!(write_env(&env, &[]).unwrap());
    assert_eq!(
        std::fs::read_to_string(&env).unwrap(),
        "IMAGE_GRAFANA=g\nGF_SMTP_USER=me\n"
    );
}

#[test]
fn the_password_is_written_when_it_changed_and_removed_without_mail() {
    let dir = scratch("password");
    let secrets = dir.join("secrets");
    assert!(write_password(&secrets, Some("s3cret"), me()).unwrap());
    let file = secrets.join(PASSWORD_FILE);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "s3cret");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o400
    );
    assert!(!write_password(&secrets, Some("s3cret"), me()).unwrap());
    assert!(write_password(&secrets, Some("other"), me()).unwrap());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "other");
    assert!(write_password(&secrets, None, me()).unwrap());
    assert!(!file.exists());
    assert!(!write_password(&secrets, None, me()).unwrap());
}
