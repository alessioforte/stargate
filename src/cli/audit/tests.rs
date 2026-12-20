use super::*;
use crate::cli::{Cli, Command};
use clap::Parser;

fn republish_args(args: &[&str]) -> RepublishArgs {
    let cli = Cli::try_parse_from(
        ["stargate", "audit", "republish"]
            .into_iter()
            .chain(args.iter().copied()),
    )
    .unwrap();
    let Some(Command::Audit(AuditArgs {
        command: AuditCommand::Republish(args),
    })) = cli.command
    else {
        panic!("expected audit republish");
    };
    args
}

#[test]
fn republish_requires_one_selection_and_rejects_bad_dates_and_ids() {
    for args in [
        vec![],
        vec!["--published-since", "2026-01-01"],
        vec![
            "--published-since",
            "2026-01-01T00:00:00Z",
            "--event-id",
            "00000000000000000000000001",
        ],
        vec![
            "--published-until",
            "2026-01-02T00:00:00Z",
            "--ids-file",
            "ids.txt",
        ],
        vec!["--event-id", "bad-id"],
        vec!["--event-id", "000000000000000000000000001"],
        vec![
            "--event-id",
            "00000000000000000000000001",
            "--status",
            "unknown",
        ],
    ] {
        assert!(
            Cli::try_parse_from(["stargate", "audit", "republish"].into_iter().chain(args))
                .is_err()
        );
    }
    let args = republish_args(&[
        "--published-since",
        "2026-01-02T00:00:00Z",
        "--published-until",
        "2026-01-01T00:00:00Z",
    ]);
    assert_eq!(
        args.filter().unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
}

#[test]
fn date_parser_requires_rfc3339_including_offset_and_accepts_fractional_seconds() {
    let expected: Timestamp = "2026-01-02T00:00:00.123Z".parse().unwrap();
    assert_eq!(
        parse_timestamp("2026-01-02T01:00:00.123+01:00").unwrap(),
        expected
    );
    assert_eq!(
        parse_timestamp("2026-01-02t00:00:00.123z").unwrap(),
        expected
    );
    for invalid in [
        "2026-01-02",
        "2026-01-02 00:00:00Z",
        "20260102T000000Z",
        "2026-01-02T00:00:00",
        "2026-01-02T00:00:00Z[UTC]",
        "2026-01-02T00:00:00+0100",
        "2026-01-02T00:00:00.Z",
        "2026-13-02T00:00:00Z",
    ] {
        assert!(parse_timestamp(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn id_files_are_validated_in_full_and_combined_with_repeated_arguments() {
    let path = std::env::temp_dir().join(format!("audit-ids-{}.txt", ulid::Ulid::generate()));
    std::fs::write(
        &path,
        "00000000000000000000000002\n\n00000000000000000000000001\r\n",
    )
    .unwrap();
    let args = republish_args(&[
        "--event-id",
        "00000000000000000000000001",
        "--event-id",
        "00000000000000000000000003",
        "--ids-file",
        path.to_str().unwrap(),
        "--dry-run",
    ]);
    assert!(args.dry_run);
    let filter = args.filter().unwrap();
    let OutboxRepublishSelection::EventIds(ids) = filter.selection() else {
        panic!("expected IDs");
    };
    assert_eq!(ids.len(), 3);
    assert_eq!(
        filter.statuses(),
        &[
            OutboxStatus::Published,
            OutboxStatus::Archived,
            OutboxStatus::DeadLettered
        ]
    );
    std::fs::write(&path, "00000000000000000000000002\ninvalid\n").unwrap();
    let error = republish_args(&["--ids-file", path.to_str().unwrap()])
        .filter()
        .unwrap_err();
    assert!(error.to_string().contains(":2:"));
    std::fs::write(&path, "\n").unwrap();
    assert!(
        republish_args(&["--ids-file", path.to_str().unwrap()])
            .filter()
            .is_err()
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn window_and_explicit_state_defaults_match_recovery_contract() {
    let filter = republish_args(&["--published-since", "2026-01-01T00:00:00Z"])
        .filter()
        .unwrap();
    assert_eq!(filter.statuses(), &[OutboxStatus::Published]);
    let filter = republish_args(&[
        "--event-id",
        "00000000000000000000000001",
        "--status",
        "dead_lettered",
        "--status",
        "archived",
    ])
    .filter()
    .unwrap();
    assert_eq!(
        filter.statuses(),
        &[OutboxStatus::DeadLettered, OutboxStatus::Archived]
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn edge_republication_reports_that_it_has_no_relay_without_opening_a_database() {
    let error = republish(republish_args(&[
        "--event-id",
        "00000000000000000000000001",
    ]))
    .await
    .unwrap_err();
    assert!(error.to_string().contains("edge has no audit relay"));
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn export_writes_valid_ids_across_pages_and_stops_on_a_failed_writer() {
    use ::db::{
        DbStore,
        ent::{AuditId, TrustedAdminActor, TrustedAuditContext, TrustedAuditRequest},
    };
    crate::data::db::with_test_database(async {
        let service = db::service();
        let context = TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin(AuditId::new().to_string()),
            TrustedAuditRequest::from_http(AuditId::new().to_string(), None, None, None),
        );
        for n in 0..(EXPORT_PAGE_SIZE * 2 + 5) {
            service
                .create_organization(&format!("Export {n}"), None, None, context.clone())
                .await
                .unwrap();
        }
        let filter =
            OutboxExportFilter::new(OutboxTimeWindow::default(), vec![OutboxStatus::Pending]);
        let mut output = Vec::new();
        export_ids(&filter, &mut output).await.unwrap();
        let output = String::from_utf8(output).unwrap();
        assert_eq!(output.lines().count(), (EXPORT_PAGE_SIZE * 2 + 5) as usize);
        for line in output.lines() {
            AuditId::parse(line).unwrap();
        }
        let unique: std::collections::HashSet<_> = output.lines().collect();
        assert_eq!(unique.len(), output.lines().count());

        struct ClosedPipe {
            bytes: Vec<u8>,
            limit: usize,
        }
        impl Write for ClosedPipe {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                let size = data.len().min(self.limit - self.bytes.len());
                if size == 0 {
                    return Err(io::Error::from(io::ErrorKind::BrokenPipe));
                }
                self.bytes.extend_from_slice(&data[..size]);
                Ok(size)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut pipe = ClosedPipe {
            bytes: vec![],
            limit: (EXPORT_PAGE_SIZE as usize + 5) * 27,
        };
        let error = export_ids(&filter, &mut pipe).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(pipe.bytes, &output.as_bytes()[..pipe.limit]);
        let mut again = Vec::new();
        export_ids(&filter, &mut again).await.unwrap();
        assert_eq!(again, output.as_bytes());
    })
    .await;
}
