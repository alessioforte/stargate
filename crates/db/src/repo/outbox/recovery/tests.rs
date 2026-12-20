use super::*;
#[cfg(feature = "postgres")]
use crate::ent::{OutboxEventFilter, OutboxStatusCounts};
use crate::ent::{OutboxRepublishFilter, OutboxRepublishSelection};
use crate::repo::outbox::archive_tests::Fixture;
use crate::service::Service;

async fn seed_states(fixture: &Fixture) {
    for n in 1..=5 {
        fixture.insert(n).await;
    }
    sqlx::query(
        "UPDATE outbox_events SET created_at = $1, published_at = $2,
         ack_outcome = CASE seq WHEN 3 THEN 'stored' WHEN 4 THEN 'duplicate'
             WHEN 5 THEN 'dead_lettered' END,
         ack_reason = CASE seq WHEN 5 THEN 'validation_error' END,
         publish_attempts = 7, next_publish_at = $2, acked_at = $2 WHERE seq > 1",
    )
    .bind("2026-01-01T00:00:00Z".parse::<crate::Timestamp>().unwrap())
    .bind("2026-01-02T00:00:00Z".parse::<crate::Timestamp>().unwrap())
    .execute(&fixture.pool)
    .await
    .unwrap();
}

#[tokio::test]
#[cfg_attr(
    feature = "postgres",
    ignore = "requires a live PostgreSQL test database"
)]
async fn export_defaults_states_windows_and_sequence_pages() {
    let fixture = Fixture::new(false).await;
    seed_states(&fixture).await;
    let service = Service::new(fixture.pool.clone());
    let filter = OutboxExportFilter::new(OutboxTimeWindow::default(), vec![]);
    let mut exported = Vec::new();
    let mut cursor = 0;
    loop {
        let rows = service.export_outbox_ids(&filter, cursor, 2).await.unwrap();
        if rows.is_empty() {
            break;
        }
        cursor = rows.last().unwrap().0;
        exported.extend(rows.into_iter().map(|(_, id)| id.to_string()));
    }
    assert_eq!(
        exported,
        (2..=4).map(|n| format!("{n:026}")).collect::<Vec<_>>()
    );
    for (status, expected) in [(OutboxStatus::Pending, 1), (OutboxStatus::DeadLettered, 5)] {
        let filter = OutboxExportFilter::new(OutboxTimeWindow::default(), vec![status]);
        let ids = service.export_outbox_ids(&filter, 0, 10).await.unwrap();
        assert_eq!(ids.len(), 1);
        assert_eq!(ids[0].1.as_str(), format!("{expected:026}"));
    }
    let at = "2026-01-01T00:00:00Z".parse().unwrap();
    let filter =
        OutboxExportFilter::new(OutboxTimeWindow::new(Some(at), Some(at)).unwrap(), vec![]);
    assert!(
        service
            .export_outbox_ids(&filter, 0, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let filter = OutboxExportFilter::new(OutboxTimeWindow::new(Some(at), None).unwrap(), vec![]);
    assert_eq!(
        service
            .export_outbox_ids(&filter, 0, 10)
            .await
            .unwrap()
            .len(),
        3
    );
    let filter = OutboxExportFilter::new(OutboxTimeWindow::new(None, Some(at)).unwrap(), vec![]);
    assert!(
        service
            .export_outbox_ids(&filter, 0, 10)
            .await
            .unwrap()
            .is_empty()
    );
    fixture.close().await;
}

#[test]
fn recovery_requires_a_selection_and_ordered_window() {
    let early = "2026-01-01T00:00:00Z".parse().unwrap();
    let late = "2026-01-02T00:00:00Z".parse().unwrap();
    assert!(OutboxTimeWindow::new(Some(late), Some(early)).is_err());
    assert!(
        OutboxRepublishFilter::new(OutboxRepublishSelection::EventIds(vec![]), vec![]).is_err()
    );
    assert!(
        OutboxRepublishFilter::new(
            OutboxRepublishSelection::PublishedWindow(OutboxTimeWindow::default()),
            vec![]
        )
        .is_err()
    );
}

#[cfg(feature = "postgres")]
fn all_ids() -> OutboxRepublishFilter {
    OutboxRepublishFilter::new(
        OutboxRepublishSelection::EventIds(
            (1..=5)
                .map(|n| AuditId::parse(format!("{n:026}")).unwrap())
                .collect(),
        ),
        vec![],
    )
    .unwrap()
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL test database"]
async fn manual_republication_is_atomic_preserves_events_and_skips_pending_and_empty_selections() {
    let fixture = Fixture::new(false).await;
    seed_states(&fixture).await;
    let service = Service::new(fixture.pool.clone());
    let original = service
        .query_outbox_events(&OutboxEventFilter::default(), 10, 0)
        .await
        .unwrap();
    let counts = OutboxStatusCounts {
        pending: 0,
        published: 1,
        archived: 2,
        dead_lettered: 1,
    };
    assert_eq!(
        service
            .republish_outbox_events(&all_ids(), true)
            .await
            .unwrap(),
        counts
    );
    assert_eq!(
        service
            .query_outbox_events(&OutboxEventFilter::default(), 10, 0)
            .await
            .unwrap(),
        original
    );

    let pending =
        OutboxRepublishFilter::new(all_ids().selection().clone(), vec![OutboxStatus::Pending])
            .unwrap();
    assert_eq!(
        service
            .republish_outbox_events(&pending, false)
            .await
            .unwrap()
            .total(),
        0
    );
    let unknown = OutboxRepublishFilter::new(
        OutboxRepublishSelection::EventIds(vec![AuditId::new()]),
        vec![],
    )
    .unwrap();
    assert_eq!(
        service
            .republish_outbox_events(&unknown, false)
            .await
            .unwrap()
            .total(),
        0
    );
    assert_eq!(
        service
            .count_outbox_events(&OutboxEventFilter::default())
            .await
            .unwrap(),
        5
    );

    // A failed control-event insert must roll back every delivery-state update.
    sqlx::query("ALTER TABLE outbox_events ADD CONSTRAINT reject_recovery CHECK (payload::jsonb ->> 'action' <> 'audit_outbox.republished')")
        .execute(&fixture.pool).await.unwrap();
    assert!(
        service
            .republish_outbox_events(&all_ids(), false)
            .await
            .is_err()
    );
    assert_eq!(
        service
            .query_outbox_events(&OutboxEventFilter::default(), 10, 0)
            .await
            .unwrap(),
        original
    );
    sqlx::query("ALTER TABLE outbox_events DROP CONSTRAINT reject_recovery")
        .execute(&fixture.pool)
        .await
        .unwrap();

    assert_eq!(
        service
            .republish_outbox_events(&all_ids(), false)
            .await
            .unwrap(),
        counts
    );
    for before in &original {
        let after = service
            .get_outbox_event_by_id(&before.event_id)
            .await
            .unwrap()
            .unwrap();
        if before.status() == OutboxStatus::Pending {
            assert_eq!(after, *before);
        } else {
            let mut expected = before.clone();
            expected.published_at = None;
            expected.ack_outcome = None;
            expected.ack_reason = None;
            expected.acked_at = None;
            expected.publish_attempts = 0;
            expected.next_publish_at = None;
            assert_eq!(after, expected);
        }
    }
    let rows = service
        .query_outbox_events(&OutboxEventFilter::default(), 10, 0)
        .await
        .unwrap();
    assert_eq!(rows.len(), 6);
    let event: serde_json::Value = serde_json::from_str(&rows[0].payload).unwrap();
    assert_eq!(event["action"], "audit_outbox.republished");
    assert_eq!(event["actor"]["type"], "system");
    assert_eq!(event["scope"]["kind"], "control_plane");
    assert_eq!(event["metadata"]["count"], 4);
    assert_eq!(event["metadata"]["selection"]["event_id_count"], 5);
    for row in original {
        assert!(!rows[0].payload.contains(&row.event_id));
    }
    fixture.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL test database"]
async fn publication_window_defaults_to_published_and_can_select_archived() {
    let fixture = Fixture::new(false).await;
    seed_states(&fixture).await;
    let service = Service::new(fixture.pool.clone());
    let at = "2026-01-02T00:00:00Z".parse().unwrap();
    let before =
        OutboxRepublishSelection::PublishedWindow(OutboxTimeWindow::new(None, Some(at)).unwrap());
    assert_eq!(
        service
            .republish_outbox_events(&OutboxRepublishFilter::new(before, vec![]).unwrap(), false)
            .await
            .unwrap()
            .total(),
        0
    );
    let since =
        OutboxRepublishSelection::PublishedWindow(OutboxTimeWindow::new(Some(at), None).unwrap());
    let filter = OutboxRepublishFilter::new(since.clone(), vec![]).unwrap();
    assert_eq!(
        service
            .republish_outbox_events(&filter, false)
            .await
            .unwrap()
            .published,
        1
    );
    assert_eq!(fixture.row(3).await.status(), OutboxStatus::Archived);
    let filter = OutboxRepublishFilter::new(since, vec![OutboxStatus::Archived]).unwrap();
    assert_eq!(
        service
            .republish_outbox_events(&filter, false)
            .await
            .unwrap()
            .archived,
        2
    );
    fixture.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a live PostgreSQL test database"]
async fn recovery_id_selection_uses_primary_key_on_large_history() {
    let fixture = Fixture::new(false).await;
    sqlx::query(
        "INSERT INTO outbox_events (event_id, payload, published_at)
         SELECT lpad(n::text, 26, '0'), json_build_object('event_id', lpad(n::text, 26, '0'),
         'operation_id', NULL)::text, NOW() FROM generate_series(1, 200000) AS n",
    )
    .execute(&fixture.pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE outbox_events")
        .execute(&fixture.pool)
        .await
        .unwrap();
    for size in [1, 5] {
        let filter = OutboxRepublishFilter::new(
            OutboxRepublishSelection::EventIds(
                (1..=size)
                    .map(|n| AuditId::parse(format!("{n:026}")).unwrap())
                    .collect(),
            ),
            vec![],
        )
        .unwrap();
        let mut query = QueryBuilder::<Db>::new("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) ");
        super::postgres::push_selection(&mut query, &filter);
        let plan: serde_json::Value = query
            .build_query_scalar()
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        let plan = plan.to_string();
        assert!(plan.contains("outbox_events_pkey"), "{plan}");
        assert!(plan.contains("Index Cond"), "{plan}");
        assert!(!plan.contains("Seq Scan"), "{plan}");
    }
    fixture.close().await;
}
