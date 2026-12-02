# Durable store cleanup

Deleting a user, organization, membership, service account or API key, revoking
an API key, and changing a password commit their store-cleanup intent in the
same SQL transaction as the mutation and audit event. The intent retains the
user IDs and key hashes needed after SQL cascade deletion. A failed SQL
transaction leaves neither a mutation nor an intent.

The HTTP flow attempts the pending cleanup immediately. A worker in both Edge
and Cluster retries it after failures, including after process loss. It checks
for due work every second, handles at most 100 intents per turn and stores an
exponential retry delay of 1, 2, 4 seconds up to 300 seconds per intent. A
malformed payload also stays pending with backoff and an error log. SQL failure
leaves the claim pending; it is never reported as completed.

A PostgreSQL row lock covers execution and the completion update. Background
workers skip locked rows; an explicit claim from an HTTP mutation or retry waits
for its owner, with a transaction-local 5-second lock timeout. After waiting, it
returns no claim only when the intent is absent or completed; a failed intent
is claimed again immediately. A lock timeout is an error, never a successful
cleanup response. SQLite holds its writer transaction for that interval, so a
long cleanup can delay other SQL writers. No expiring lease can let two workers
own one intent at the same time. A crash releases the claim, so execution is
at least once: after a crash between store success and the SQL completion commit,
the next worker repeats the revocation. Login invalidation generates a fresh
random generation for each execution, including a reconnect retry. Repeated
cleanup may end a login started while an earlier intent was still pending.
API-key purges are unconditional confirmed deletions. Session index fields
remain when replica confirmation fails, so a later execution can repeat the
same deletions. Client logout delivery remains best effort.

Completed intents are retained for 30 days, with up to 1000 removed every minute.
Pending intents are never removed by retention. Back up the SQL database: the
queue is part of the security state needed to finish its committed mutations.

## Diagnostics

`GET /admin/health` includes:

```json
{
  "cleanup": {
    "pending": 2,
    "oldestPendingAgeSecs": 14.5,
    "updatedAt": "2026-12-02T10:00:00+00:00",
    "available": true
  }
}
```

This is the responding worker's cached SQL sample, refreshed between turns.
`available: false` means no successful current sample is available. Pending
cleanup does not change readiness or the health endpoint's HTTP status. Inspect
it even when the response is `200`. The gauges `stargate.iam.cleanup.pending`
and `stargate.iam.cleanup.oldest_pending_age` expose the same sample; aggregate
with max across replicas, because every replica samples the same SQL backlog.
The gauges are absent when the latest sampling attempt failed. The
[monitoring catalog](monitoring.md) defines an alert for delayed cleanup.

## Admin API

Both endpoints require a super-admin user bearer token. Admin-key capabilities
cannot grant access. They are part of the admin plane and documented by the
listener's `/docs` OpenAPI document. When Redis is down, use a SQL-backed admin
key with `health:read` to inspect health; super-admin token verification remains
fail closed until the store recovers.

`GET /admin/store-cleanup?limit=20&after=<cursor>` returns pending intents in
ascending ID order. `limit` is clamped to 1–100. The response has `data` and
`nextCursor`; pass that cursor as `after` to continue. A full page can have a
cursor even when the following page is empty. Each entry contains `id`,
`resourceKind`, `resourceId`, `createdAt`, `nextAttemptAt` and `attempts`. The
private payload, including authentication cache hashes, is never returned.
Rows may complete between pages.

`POST /admin/store-cleanup/{id}/retry` bypasses backoff and executes the same
exclusive claim protocol, waiting for another owner to finish. On PostgreSQL,
the row-lock wait is bounded to 5 seconds; a timeout returns `500`. It returns
`204` after successful execution or when the intent is absent or completed.
If the previous owner failed, the request claims and executes the intent again.
A failed store operation returns
`503 auth.state_unavailable` with `Retry-After: 10` and keeps the intent pending
with another recorded attempt. Other internal failures retain their usual
`500` response. Repeating the request cannot execute one intent concurrently.
