# Audit event delivery

Stargate writes an immutable JSON event to SQL's `outbox_events` in the same
transaction as the mutation. In cluster deployments each replica relays batches
to Redis Streams. The consumer and its archive are separate services. Edge has
no relay: inspect events through `GET /admin/outbox-events` and
`GET /admin/outbox-events/{event_id}`.

## Consumer contract

Each stream entry has exactly one field, `payload`, containing the stored JSON
verbatim. Stream IDs identify deliveries; `event_id` identifies the event.
Delivery is at least once: a publish followed by a failed SQL commit can deliver
the same payload again. Deduplicate durably by `event_id` before acknowledging.
Each claimed batch is ordered by SQL `seq`; batches from different replicas
can interleave. There is no global delivery order. Use `occurred_at` for event
time ordering if needed, allowing ties and delayed deliveries.

Event version 1 has the following fields. Optional values are explicit JSON
`null` unless otherwise noted; consumers should tolerate new metadata keys.

| Field | Type and meaning |
| --- | --- |
| `event_id` | Uppercase 26-character Crockford Base32 ULID |
| `event_version` | Integer, currently `1` |
| `occurred_at` | RFC 3339 UTC timestamp |
| `scope` | Object: `kind` is `application`, `control_plane`, or `organization`; the last also has an `organization_id` ULID |
| `operation_id` | Optional ULID correlating events from one operation; no pairing semantics |
| `actor` | Object: `type`, optional `id`, and `email` (always null in version 1) |
| `service` | Object with `name: "stargate"` |
| `resource` | Object with `type`, `id`, optional `name` |
| `action` | Resource-specific action, such as `user.created` |
| `operation` | `create`, `update`, `delete`, `restore`, `archive`, or a custom operation string; Stargate validates action/operation pairs |
| `before`, `after` | Optional JSON snapshot objects, sanitized by the producer |
| `metadata` | JSON object (empty when absent), including safe source/correlation facts |
| `request` | Optional object: `request_id`, optional `trace_id`, `ip_address`, `user_agent` |

Allowed `actor.type` values are `admin`, `admin_key`, `anonymous`, `api_key`,
`external_identity`, `service`, `system` and `user`. Resource types are
`admin_key`, `api_key`, `audit_outbox`, `config_document`, `credential`,
`oauth_client`, `oauth_consent`, `organization`, `organization_membership`, `service_account`,
`super_admin`, `user` and `user_invitation`. Administrative events use
`control_plane`; `user_invitation.completed` is written in application scope by the
anonymous invited person. Invitation events are `user_invitation.created`,
`.resent`, `.revoked` and `.completed`; snapshots never include the link token or
its hash. When the invitation email cannot be delivered, the new row is removed
with `user_invitation.revoked` and metadata `reason: delivery_failed`, which
closes the `created` event of that attempt.

Creating an account through another flow removes any pending or expired
invitation for the same canonical email and emits `user_invitation.revoked`
with metadata `reason: user_created` in the same transaction. The revocation
uses the actor and scope of `user.created`. Deleting an organization removes
its invitations through the SQL cascade without individual invitation events.

Manual recovery emits `audit_outbox.republished` with resource type
`audit_outbox`, resource ID `outbox_events`, operation `update`, system actor
and `control_plane` scope. Its metadata contains `selection` (a publication
window, or only `event_id_count` for an ID selection), `statuses`, total `count`
and original-state `counts`. It includes neither event ID lists nor payloads;
`before` and `after` are null. Dry runs and zero affected rows emit no event.
See [Audit CLI](cli.md#recover-audit-delivery-and-export-event-ids).

Login/logout do not produce audit events. Secrets and full configuration
contents are excluded from producer snapshots. Saving a user's own language emits
`user.updated` in application scope with `source: account`, `changed_fields:
["attrs.locale"]`, and before/after snapshots containing only `locale`. An
unchanged language emits no event.

Limits are UTF-8 serialized bytes: whole event 65,536; each before/after
snapshot 16,384; metadata 8,192; snapshot string 2,048; snapshot array 64 items;
dynamic JSON nesting 8 levels. Type/action fields are at most 128 bytes,
custom operations 64, identifiers and resource names 255, actor email 320
(but prohibited in version 1), IP address 64 and user agent 512. Identifier, type and request fields reject
ASCII control characters. Request trace IDs use the same 255-byte identifier limit; HTTP producers
supply the valid OpenTelemetry trace ID when available. The validated producer contract lives in
`crates/db/src/ent/raw_audit.rs`.

This example is the control-plane fixture exercised by
`audit_golden_fixtures_match_the_exact_serialized_payload`:

```json
{
  "event_id": "01JZ0000000000000000000003",
  "event_version": 1,
  "occurred_at": "2026-07-18T10:00:02Z",
  "scope": {
    "kind": "control_plane"
  },
  "operation_id": null,
  "actor": {
    "type": "admin",
    "id": "01JZ000000000000000000000D",
    "email": null
  },
  "service": {
    "name": "stargate"
  },
  "resource": {
    "type": "user",
    "id": "01JZ000000000000000000000E",
    "name": null
  },
  "action": "user.created",
  "operation": "create",
  "before": null,
  "after": {
    "email": "user@example.com",
    "nickname": "example"
  },
  "metadata": {
    "source": "admin_api"
  },
  "request": {
    "request_id": "request-control-plane-1",
    "trace_id": null,
    "ip_address": null,
    "user_agent": "example-client/1.0"
  }
}
```

## Configure protected delivery

Use **Redis 7.4+ or Valkey 9.0+**, as required by the state store. Before starting
Stargate, create every
configured consumer group at the beginning of the stream:

```sh
redis-cli XGROUP CREATE audit.raw audit-archiver 0 MKSTREAM
```

Set `AUDIT_STREAM_CONSUMER_GROUPS=audit-archiver` on every replica. Multiple
names are comma-separated, distinct and nonempty. A missing stream or group
pauses delivery until it exists, so creating it just after startup also works.
Keep all replicas configured consistently and use dedicated stream keys.
Consumers use `XREADGROUP` and issue `XACK` **only after durable archival**.
Recover abandoned pending entries with `XAUTOCLAIM`; explicitly archive poison
messages in a dead-letter destination before acknowledging them.

For every configured group, Stargate protects its oldest pending ID, or its
last-delivered ID when no pending entries remain. It trims with
`XTRIM MINID ~` below the minimum protected position across all groups.
Acknowledgements may arrive out of order: a stuck old entry still blocks
trimming. New entries use `XADD` without trimming. Neither manual stream
trimming/deletion nor `XGROUP SETID` rewinds are covered by this guarantee.
Adding a new group after data has already been trimmed cannot recover it;
plan group membership before publication.

Before claiming a batch, the relay pauses if stream length plus
`max(MAXLEN / 10, 4 × AUDIT_RELAY_BATCH)` reaches `AUDIT_STREAM_MAXLEN`.
Trimming continues during the pause, and acknowledgements automatically let
delivery resume. Concurrent replicas and approximate trimming can temporarily
exceed the target: it is a capacity target, not an exact byte or entry cap.
Size for event rate × tolerated consumer outage, plus the margin and Redis
entry overhead. Events beyond stream capacity wait durably in PostgreSQL;
size and monitor its storage too. A single unacknowledged entry can pause the
whole relay: alert on its age and fix the consumer rather than deleting it.

With **no configured groups**, legacy `XADD MAXLEN ~` behavior can lose events
before consumers archive them. `AUDIT_STREAM_MAXLEN=0` removes the capacity
pause; protected trimming still runs with groups, but Redis memory can grow
without bound while consumers lag. Without groups and with zero max length,
there is no stream trimming at all.

## Archive acknowledgements

Cluster deployments can retain each outbox row until the archive reports an
outcome. Enable the feature in this order:

1. Deploy an archive that writes acknowledgements for `service.name=stargate`.
   Configure the archive to create and recreate its group on the raw stream
   from `0-0`, including after stream loss. The relay uses this group's position
   to determine which events are still queued.
2. Upgrade every Stargate replica and grant its Redis user access to the
   acknowledgement stream. See [Redis ACLs](redis-keys.md#acl).
3. Configure the archive's raw consumer group in
   `AUDIT_STREAM_CONSUMER_GROUPS`. Set `AUDIT_ACK_STREAM=audit.acks.stargate`
   consistently on all replicas.

The archive commits the event or verifies a matching event already exists,
appends its acknowledgement with `XADD MAXLEN ~`, then acknowledges the raw
entry. For a rejected event it writes the dead-letter record first, then
follows the same order. The acknowledgement stream can trim independently of
its group. A lost acknowledgement can cause the relay to send the same event
again. The archive deduplicates by event ID and payload hash.

Each acknowledgement is a Redis Stream entry with these string fields:

| Field | Value |
| --- | --- |
| `version` | `1` |
| `event_id` | ULID from the raw payload |
| `outcome` | `stored`, `duplicate` or `dead_lettered` |
| `reason` | Required for `dead_lettered`. Defined values include `invalid_payload`, `validation_error`, `canonicalization_error`, `scope_resolution_error`, `hash_conflict` and `max_deliveries_exceeded`. A `hash_conflict` indicates that the same ID was archived with a different payload. |
| `acked_at` | RFC 3339 timestamp in UTC |

A version 1 entry has exactly these fields, once each: four with `stored` or
`duplicate`, five with `dead_lettered`. `event_id` is an uppercase ULID. Any
other shape, such as an extra, missing, repeated or invalid field, is malformed.
A new field, even an optional one, requires a new `version`.

Keep personal data and error details out of the acknowledgement. The relay
accepts new rejection codes, bounds the saved reason to 128 ASCII bytes and
logs the event ID and reason when recording a rejection. It counts and
acknowledges unsupported versions, malformed entries and unknown event IDs.
It commits SQL before acknowledging valid entries. All replicas share one
logical consumer and can recover each other's pending entries. A successful
outcome supersedes a prior rejection. A late outcome also applies after
the send limit is reached.

| Variable | Default | Meaning |
| --- | --- | --- |
| `AUDIT_ACK_STREAM` | Empty | Enables acknowledgements when set. The key must end in `.stargate` and differ from `AUDIT_REDIS_STREAM`. |
| `AUDIT_ACK_GROUP` | `stargate-relay` | The relay creates this group from `0` on first use and after it is lost. |
| `AUDIT_ACK_TIMEOUT_SECS` | `900` | First wait for an archive outcome. |
| `AUDIT_ACK_BACKOFF_MAX_SECS` | `21600` | Upper bound on the wait, which doubles after each send. |
| `AUDIT_REPUBLISH_BATCH` | `100` | Maximum rows resent per replica per relay interval. |
| `AUDIT_PUBLISH_MAX_ATTEMPTS` | `10` | Total sends per row, including its initial publication. |

The timeout, backoff maximum, batch and attempt limit must be positive. The
backoff maximum must be at least the timeout. The relay uses nonblocking reads
even while publication is paused. If a read fails or the cycle reaches its
acknowledgement read limit, new rows can still go out when stream capacity
allows. Republication waits for a successful drain.

With protected groups, the relay uses the oldest raw entry still awaiting
delivery or acknowledgement, or the observation time if the groups are caught
up. It ages this observation by the lesser of 60 seconds and the acknowledgement
timeout. A row is eligible for republication only if its last publication plus
the same margin precedes that boundary. The delay gives acknowledgements time
to reach SQL. The margin accounts for clock differences and for SQL recording
publication before the Redis append. Keep the clocks synchronized. If an event
is still queued, its row keeps its existing attempt count. Without protected
groups, only the timeout, backoff and publication limits apply.

Previously published rows without an outcome are eligible under the same rules.
Allow for a bounded wave of duplicate deliveries when enabling the feature.
When the archive is unavailable, budget PostgreSQL storage for the event rate
times the longest expected outage, multiplied by the row size including indexes.
Also budget for retained archived rows and accumulated dead-lettered rows.
Rows awaiting an outcome remain in SQL even after reaching the send limit.
While the archive is stopped, every relay cycle of each replica rereads the
rows whose resend deadline has passed, and rows at the send limit stay at the
head of that deadline index: the default stream capacity pauses publication
near 90,000 such rows, about 80–100 ms of PostgreSQL time per cycle, while
`AUDIT_STREAM_MAXLEN=0` leaves their number unbounded.

## Recovery after Redis data loss

A missing raw stream, a relay paused with `group_missing`, lost consumer
positions, or IDs missing during archive reconciliation can signal Redis
data loss. Confirm the incident against Redis persistence/failover records
and the archive's durable state. A successful XADD alone is not archival.
Restore Redis and have the archive recreate every protected raw group from
`0-0`, never from `$`; recreate other configured groups the same way. The
relay recreates its own archive acknowledgement group from zero.

With archive acknowledgements enabled, unarchived published rows are resent
automatically after their deadline, within the attempt and batch limits.
Manual republication is for remaining cases, such as exhausted attempts or
an explicitly investigated rejection. With acknowledgements disabled,
published rows do not return to the queue automatically.

1. Establish the last known safe publication time. Start before it with a
   margin for in-flight work and uncertainty about when data was lost. Bound
   the end of the affected interval explicitly. Recovery can use only rows
   still retained in SQL: check `AUDIT_OUTBOX_RETENTION` and the oldest
   available rows. Already pruned events require an external backup or a
   separate archive recovery process.
2. Preview the retained published rows, then run the same selection without
   `--dry-run`:

   ```bash
   stargate audit republish --published-since 2026-12-01T10:00:00Z \
     --published-until 2026-12-01T12:00:00Z --dry-run
   stargate audit republish --published-since 2026-12-01T10:00:00Z \
     --published-until 2026-12-01T12:00:00Z
   ```

   The window uses the latest publication time, not creation time. By
   default it selects only `published`, leaving archived and rejected rows
   alone. The relay sends the original payload and `event_id` again; archive
   deduplication handles copies already stored. The command records criteria
   and counts as `audit_outbox.republished` in the same SQL transaction.
3. Wait for the relay and archive to drain the queue, then export expected
   IDs and reconcile them with the archive's durable contents:

   ```bash
   stargate audit export-ids --created-until 2026-12-01T12:00:00Z \
     --output expected-ids.txt
   ```

   Export defaults to `published` and `archived`. Its bounds use creation
   time, so include older events that were queued before the incident but
   published during it; omit the lower creation bound if that time is
   uncertain. Neither a never-sent `pending` row nor a rejected
   `dead_lettered` row belongs in the default loss comparison. Run archive
   reconciliation with this file. For confirmed missing IDs still retained
   in SQL, preview `audit republish --ids-file missing-ids.txt --dry-run`,
   then repeat without `--dry-run` and reconcile again.

A missing `published` ID can still be in transit: recheck after the archive
has processed its backlog before classifying it as a loss. A missing
`archived` ID means the archive lost an event it had confirmed. Investigate
that separately with `audit export-ids --status archived --output archived-ids.txt`,
recover the archive, and republish the confirmed missing IDs when appropriate.
An ID selection includes archived and dead-lettered rows by default, while
pending rows never change. Use explicit `--status` filters to narrow it.
For all options, see [Audit CLI](cli.md#recover-audit-delivery-and-export-event-ids).

## Diagnostics and retention

`/admin/health` exposes cached cluster-only `audit` diagnostics: `relay`
(`running`, `paused`, `failing`, `disabled`), optional `pauseReason`
(`consumer_backlog`, `group_missing`), `pendingEvents`,
`oldestPendingAgeSecs`, optional `streamLength` and
`oldestUnconfirmedAgeSecs`, plus `updatedAt`. Absent stream measurements mean
not yet known, not zero. Disabling the relay leaves its diagnostics disabled
without background queries. Audit backlog does not change readiness or the
overall health status. The Console displays the same diagnostics. If its most
recent health request failed, the home shows an unknown state and the last
successful check time, hides health-derived audit values throughout retries,
and restores them after a successful check. Overview counts and configured
sign-in options remain available.

With `AUDIT_ACK_STREAM` enabled, `audit` also includes `unarchivedEvents`,
`oldestUnarchivedAgeSecs`, `deadLetteredEvents` and `exhaustedEvents` once the
first SQL sample succeeds. These fields and their gauges are absent when
acknowledgements are disabled; no archive-backlog query runs in that mode.
Archive counts run at most once every 30 seconds per replica, including while
draining a continuous backlog. With a relay interval above 15 seconds, the
sample interval grows to twice that interval. Existing pending/stream checks
keep their cadence. A failed sample retains the last successful values and
logs a warning; the next attempt waits the same interval. `updatedAt` describes
the relay cache update, not the archive sample's age.

Unarchived means pending or published without an archive outcome. Its oldest
age starts at `created_at`, and is zero for an empty backlog. Dead-lettered
rows count separately; they contribute neither backlog nor age. Exhausted
rows are published without an outcome and have reached
`AUDIT_PUBLISH_MAX_ATTEMPTS`; they need manual recovery. Enabling
acknowledgements for retained published history can immediately trigger the
oldest-unarchived alert until acknowledgements arrive. Investigate archive
lag before classifying that initial signal as fresh delivery loss.

Observable OTLP gauges:

| Metric | Unit |
| --- | --- |
| `stargate.audit.outbox.pending` | Events |
| `stargate.audit.outbox.oldest_pending_age` | Seconds |
| `stargate.audit.outbox.unarchived` | Events, acknowledgements enabled only |
| `stargate.audit.outbox.oldest_unarchived_age` | Seconds, acknowledgements enabled only |
| `stargate.audit.outbox.dead_lettered` | Events, acknowledgements enabled only |
| `stargate.audit.outbox.attempts_exhausted` | Events, acknowledgements enabled only |
| `stargate.audit.stream.length` | Entries |
| `stargate.audit.stream.oldest_unconfirmed_age` | Seconds |
| `stargate.audit.relay.paused` | 0/1, bounded `stargate.reason` label |

Outbox gauges describe the same global backlog on every replica: aggregate
with **max**, never sum. Stream gauges also describe the shared stream.
`oldest_unconfirmed_age` is zero when groups are caught up and absent without
groups. Pause logs occur on entry and recovery. Redis/SQL command errors set
`failing` and use retry backoff. Existing relay records/duration/errors metrics
remain available. `stargate.audit.outbox.pruned` counts deleted rows per replica;
its increments can be summed. `stargate.audit.relay.republished` counts automatic
republications only after their SQL commit. `stargate.audit.relay.acknowledgements`
counts reader work with fixed `stargate.outcome` values: `updated`,
`already_final`, `unknown_event`, `unknown_version`, `invalid`, `sql_error`,
and `deleted` (pending entries Redis trimmed before recovery). SQL failures
and redelivery can count the same acknowledgement more than once; these are
work counters, not unique archived-event totals. No archive reason becomes a
metric attribute. See [Monitoring](monitoring.md) for alerts and response.

Cluster defaults to `AUDIT_OUTBOX_RETENTION=30d`; a tools-format duration
(`ns`, `us`, `ms`, `s`, `m`, `h`, `d`, `w`) or `none` is accepted. At most every
ten minutes per replica, maintenance runs in batches of 1,000, skipping
locked rows. With acknowledgements enabled, it deletes only `stored` and
`duplicate` rows, measuring the age from `acked_at`. With acknowledgements
disabled, it measures the age from publication and deletes published rows.
Dead-lettered rows survive either mode. Unpublished rows are never removed.
After pruning, admin lists omit those rows and lookup by ID returns 404.
The stream and archive have independent retention; SQL maintenance never
removes Redis entries. Edge performs no pruning. The SQL outbox is a delivery
buffer, not a permanent audit archive. Choose archival retention separately.
