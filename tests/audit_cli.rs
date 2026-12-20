#![cfg(feature = "sqlite")]

use db::{
    DbStore,
    ent::{AuditId, TrustedAdminActor, TrustedAuditContext, TrustedAuditRequest},
    service,
};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Command, Stdio},
};

fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stargate"));
    command.current_dir(root);
    for line in include_str!("../.env.example").lines() {
        if let Some((name, _)) = line.trim_start_matches('#').trim_start().split_once('=')
            && name
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        {
            command.env_remove(name);
        }
    }
    command
        .env("DATA_PATH", root)
        .env("RUST_LOG", "trace")
        .env("LOG_FORMAT", "invalid")
        .env("DB_MIGRATE_ON_START", "false");
    command
}

#[tokio::test]
async fn export_stdout_files_and_closed_pipes_have_only_ids_and_never_mutate_the_outbox() {
    let root = std::env::temp_dir().join(format!("audit-cli-{}", ulid::Ulid::generate()));
    std::fs::create_dir(&root).unwrap();
    let service = service::init_sqlite_file(&root.join("sqlite.db"))
        .await
        .unwrap();
    service.migrate().await.unwrap();
    let context = TrustedAuditContext::admin_control_plane(
        TrustedAdminActor::admin(AuditId::new().to_string()),
        TrustedAuditRequest::from_http(AuditId::new().to_string(), None, None, None),
    );
    // More than two export pages and a pipe buffer: the child must stop when
    // its reader exits, rather than silently reporting a complete export.
    for n in 0..4005 {
        service
            .create_organization(&format!("Export {n}"), None, None, context.clone())
            .await
            .unwrap();
    }
    let default = command(&root)
        .args(["audit", "export-ids"])
        .output()
        .unwrap();
    assert!(default.status.success(), "{:?}", default);
    assert!(default.stdout.is_empty());
    let output = command(&root)
        .args(["audit", "export-ids", "--status", "pending"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    let text = std::str::from_utf8(&output.stdout).unwrap();
    assert_eq!(text.lines().count(), 4005);
    for line in text.lines() {
        db::ent::AuditId::parse(line).unwrap();
    }
    let file = root.join("ids.txt");
    let written = command(&root)
        .args(["audit", "export-ids", "--status", "pending", "--output"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(written.status.success(), "{:?}", written);
    assert!(written.stdout.is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), output.stdout);

    let mut child = command(&root)
        .args(["audit", "export-ids", "--status", "pending"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut consumed = String::new();
    for _ in 0..1005 {
        reader.read_line(&mut consumed).unwrap();
    }
    drop(reader);
    let interrupted = child.wait_with_output().unwrap();
    assert!(
        !interrupted.status.success(),
        "reader exit must be reported"
    );
    assert!(String::from_utf8_lossy(&interrupted.stderr).contains("Broken pipe"));
    assert_eq!(
        service
            .count_outbox_events(&Default::default())
            .await
            .unwrap(),
        4005
    );

    let invalid = command(&root)
        .args([
            "audit",
            "export-ids",
            "--created-since",
            "2026-02-01T00:00:00Z",
            "--created-until",
            "2026-01-01T00:00:00Z",
            "--output",
        ])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), output.stdout);
    let refused = command(&root)
        .args([
            "audit",
            "republish",
            "--event-id",
            text.lines().next().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("edge has no audit relay"));
    drop(service);
    std::fs::remove_dir_all(&root).unwrap();
}
