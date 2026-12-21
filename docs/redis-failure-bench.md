# Redis failure bench

`benches/scripts/redis_failures.py` runs a disposable cluster-profile Stargate
with local PostgreSQL and Redis containers. It checks HTTP behavior, shared
traffic budgets and recovery. The partition holds the Redis connection open
while withholding all replies. The public gateway route has ingress, rate
and quota checks. The protected route accepts a native session, a gateway API
key or a user-delegated OAuth access token. The cluster scenarios run a 3+3
Redis Cluster (`benches/scripts/redis_cluster_fixture.py`) with
`REDIS_MODE=cluster` and fail the master that owns the bench client's ingress
bucket, so every request meets the failover.

## Scenarios

| Scenario | Behavior asserted |
| --- | --- |
| `restart` | With AOF enabled, the existing session works once Redis returns. Failed-open requests get `200` without allowance headers. Failed-closed requests get `503` with `Retry-After`. Readiness stays healthy and Redis diagnostics report the outage. |
| `empty` | With persistence disabled, existing access and refresh tokens get `401` once Redis recovers. A fresh sign-in works. |
| `partition` | Gateway and IAM traffic follow their failure policies within one shared 250ms budget. Stateful auth requests and account flows (OTP/MFA, password reset, signup) return `503` with `Retry-After` using the one-second Redis budget; password-reset, signup and passwordless requests work again after recovery. A request already dispatched to its upstream completes, readiness stays healthy and the first recovered request charges its quota once. |
| `memory-full` | Redis rejects writes under `noeviction`. Session reads and PING work, login fails closed, and the limit store is reported degraded. Writes recover when memory is freed. |
| `absent-at-startup` | Stargate starts and serves readiness while Redis is down. Admin diagnostics show Redis unhealthy and session access fails closed. The existing process recovers when Redis starts. |
| `incompatible` | An older Redis without `HEXPIRE` is rejected with a capability diagnostic while Stargate serves readiness. |
| `replicated-logout` | With replica confirmation enabled, missing acknowledgments produce either an error or a warning according to settings. A successful logout stays revoked after promotion, including for the old refresh token. The first request after the endpoint switch logs out a session created before the promotion, without warm-up traffic, and confirms the deletion on the new replica. A reply-loss test then pauses that replica and drops the socket after Redis executes a deletion: both single-key and session-shaped transaction retries must report a replication shortfall rather than falsely confirm the stale replica. A subsequent logout everywhere revokes all three sessions on the promoted primary and reports the missing replica acknowledgment with `503`. |
| `cluster-failover` | Under load, the master process is killed. Until its replica accepts writes, every request is served or fails as documented: traffic checks within the shared 250ms budget, security state with `503` and `Retry-After` within one second, never `401` or `500`. Stargate then recovers without a restart, a session replicated before the failure stays valid, a logout confirmed by the replica stays revoked, and the old master rejoins as a replica without disturbing traffic. |
| `cluster-silent-failover` | The same, with the master paused instead: its sockets stay open and no reply arrives, as after a host or network loss. |
| `sentinel-failover` | The same crash checks through Sentinel discovery on one primary, two replicas and three Sentinels, with separate authentication. The returning old primary rejects Stargate writes; no ACL failures or Stargate connections may remain there. |
| `sentinel-silent-failover` | The same Sentinel checks, with the primary paused while sockets remain open. |
| `sentinel-isolated-guarded` | The old primary loses Sentinel and replication connections while Stargate can still reach it. With `min-replicas-to-write=1`, writes fail with `NOREPLICAS`. Old sockets close within the 750ms discovery bound, a logout by another Stargate process on the new primary becomes visible, and traffic recovers from the first announcement within the existing thresholds. |
| `sentinel-isolated-writable` | The same partition without a minimum replica count: the old primary still accepts writes. Polling must leave it without relying on a socket error or rejected write. |

The process that performs the successful confirmed logout in
`replicated-logout` uses a one-second `WAIT` window. That window, not the
bench's wait for the replica's replication link, is what keeps a busy CI
scheduler from turning a confirmation into a shortfall: after a diskless sync
the command stream starts at the next `REPLCONF ACK`, up to one second after
`master_link_status:up`, so the replica may take that long to acknowledge the
write. With the default 250ms window the logout reports
`503 auth.state_unavailable` even though the replica's link is up. The
no-replica shortfall checks keep the default 250ms window and their existing
bounds.

The report records recovery per endpoint when the workload can probe it
continuously. The first successful traffic check of the process under load must
finish within one second of the recovery reference, and every sampled endpoint
must recover within five seconds, including the IAM and gateway ingress checks
of a second process (`iam_ingress_deny`, `gateway_ingress_deny`) that receives
only those probes. That process is probed from the recovery reference, so its
documented start is not delayed by the main process's health checks.
During the five-second recovery window a pool entry that has not replaced its
silent socket yet may still answer a documented `503`; the window's boundary
starts at the recovery reference, and from its end every sample must be
healthy. In the cluster scenarios Redis accepts writes when the promoted
replica answers a direct `SET` for the failed slots. The local relay resumes
traffic at a known time for the partition test. Sentinel scenarios use the
first Sentinel announcement of the new primary as the recovery reference; the
report also records when that primary first accepted a direct write.
Outage latency checks allow 40ms for HTTP processing and scheduler jitter. The
Rust test checks the exact traffic budget against Tokio's clock.

## Run locally

```bash
cargo build --features cluster
python3 benches/scripts/redis_failures.py \
  --redis-image redis:7.4-alpine \
  --postgres-image postgres:17-alpine
```

Requirements: Docker, a `target/debug/stargate` built with the `cluster`
profile, and Redis 7.4+ (or Valkey 9.0+) with hash field expiry.
The `replicated-logout` scenario also requires the Rust toolchain: it compiles
and runs a test from the `store` crate, completing compilation before starting
its Redis containers or pausing a replica.
`--scenarios` selects a subset of the default run or names the
[audit delivery](#audit-delivery) scenarios, which run only when named.
`--unsupported-redis-image` changes the fixture
used for the capability rejection test, and `--output` writes the JSON report.
Containers are disposable and bind to localhost only. Each scenario stops its Stargate processes and load workers and removes
its Redis containers with their anonymous volumes, including when an assertion
fails. PostgreSQL is shared across scenarios and removed with its volume when
the bench exits. The script exits non-zero
at the first scenario whose behavior does not match.

The project's other Redis suites are `benches/scripts/test_redis_prefix.py`,
which verifies the key schema prefix, the production ACL and the
session/limiter/relay smoke test on one instance, and
`benches/scripts/test_redis_cluster.py`, which runs the store, limiter and
stream tests and the server's session flows on a disposable 3+3 cluster through
the production client. Run both with the same images; the key schema is in
`docs/redis-keys.md`, the topologies in `docs/redis-topologies.md`.

The audit relay's live tests use a disposable PostgreSQL and Redis and a
test archive writer. Run them locally from the repository root:

```sh
python3 benches/scripts/test_audit_relay.py
```

The command builds the cluster test binary, checks that the expected ignored
tests are present, and runs each against a fresh database and empty Redis.
It defaults to `postgres:17` and `redis:7.4-alpine`. Use `--postgres-image`
and `--redis-image` to select other supported images.

## CI

`.github/workflows/redis-failures.yml` runs its suites on pull requests that
touch `crates/store`, `crates/lim`, `src/data/store`, the session,
authentication and account-flow code (`src/iam/auth`, `src/iam/sess`,
`src/iam/otp`, `src/iam/pwd`, `src/iam/user`, `src/iam/email_throttle.rs`,
`src/api/account`, `src/api/signup`), the gateway limits and policies, startup
and readiness (`src/main.rs`, `src/srv/health.rs`), the admin health report
(`src/api/admin/health.rs`), the bench scripts and their fixture or this guide,
and on manual dispatch. The workflow runs on every pull request, so its
`Redis suites` check always reports a result; the suites are skipped when the
changed paths (`.github/paths/redis-failures.txt`) do not need them:

```bash
gh workflow run redis-failures.yml --ref main
```

The job builds the cluster profile, runs the prefix/ACL smoke test and the 3+3
cluster suites, the failure sampling self-tests, then this bench with
`redis:7.4-alpine` and `postgres:17-alpine`. It ends with a short
`benches/scripts/benchmark_request_paths.py` run that fails when a gateway path
exceeds its Redis round-trip cap (`docs/gateway-performance.md`). The bench
writes its JSON report to `$RUNNER_TEMP` and the job uploads it as the
`redis-failures` artifact even when a step fails. The report is rewritten after
every scenario, so a failing run keeps the scenarios that completed and an
`error` entry for the one that failed; a failover scenario's entry also carries
its `failover_timestamps` and `recovery_reference`.

## Report

`disturbance_seconds` measures the time the induced failure was active.
`recovery_by_endpoint_ms` measures the first successful response per endpoint
after the recovery reference (writes accepted, or the first Sentinel
announcement). `unexpected` is zero in a passing run. `errors`
counts failed responses and transport failures during the fault, including
expected `503` responses. The assertions include requests started far enough
inside the fault to complete within their budget. For cluster failover, security
reads started during the guarded outage window remain subject to the same
latency and status checks even if they finish after the replica is promoted.
Public requests crossing the promotion are checked in the transition window,
where partial allowance headers are possible. Every endpoint still needs
samples before, during and after the fault. An empty failover window reports
its bounds, collected and in-window sample counts, HTTP statuses and Stargate
process exit statuses (`null`/`None` means still running).

The second process's probes are checked on both sides of the recovery bound:
until the bound a response may be healthy, a `200` without allowance headers
within the ingress budget (the route's rate limit and quota fail open when the
shared budget is spent), or its documented ingress `503 *_unavailable` within
that budget; from the bound on every response must be healthy.
`failover_timestamps.sentinel_watch_errors` keeps the Sentinel watcher's errors
next to the `sentinel_watch` samples.

## Recorded results

Recorded on 2026-11-27 on an Apple M1 Pro with macOS 27.2.1 and Docker 29.9.3.
The run used `redis:7.4-alpine` and `postgres:17` pinned by index digest
(`sha256:8da19c7399dc` and `sha256:3b0cda93be7c`, native images for the host),
`redis:7.2-alpine` for `incompatible`, and wrote the report with `--output`.
The two cluster scenarios ran twice more in the same session. Their rows below
come from that session; the newer measurements in
[Cluster failover](#cluster-failover) replace them.

| Scenario | Requests | Unexpected | Errors | Disturbance (s) | Recovery (s) | Final state |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `restart` | 210 | 0 | 42 | 1.77 | 0.10 | healthy |
| `empty` | 209 | 0 | 42 | 1.74 | 0.17 | signed-out then healthy |
| `partition` | 366 | 0 | 86 | 4.62 | 0.09 | healthy |
| `memory-full` | 204 | 0 | 10 | 1.02 | 0.20 | healthy |
| `absent-at-startup` | 0 | 0 | 0 | 0.11 | 0.05 | healthy |
| `incompatible` | 0 | 0 | 0 | 0.00 | 0.00 | ready, Redis rejected |
| `replicated-logout` | 0 | 0 | 0 | 0.00 | 0.00 | logout survived promotion |
| `cluster-failover` | 350 | 0 | 21 | 2.28 | 0.31 | healthy, old master rejoined as a replica |
| `cluster-silent-failover` | 557 | 0 | 24 | 2.29 | 0.26 | healthy, old master rejoined as a replica |

Partition recovery times in `recovery_by_endpoint_ms` are measured from the
moment the relay resumed traffic.

| Endpoint | Recovery (ms) |
| --- | ---: |
| `public` | 121 |
| `deny` | 142 |
| `profile` | 105 |
| `jwt` | 103 |
| `api_key` | 142 |
| `oauth` | 145 |
| `userinfo` | 105 |
| `iam_ingress_deny` | 118 |
| `gateway_ingress_deny` | 124 |
| `oauth_refresh` | 131 |
| `account_flows` | 116 |

### Cluster failover

On 2026-12-09, three runs of each cluster scenario passed on an Apple M1 Pro
(macOS 27.2.1) with Docker 29.10.1, using the cluster debug binary. Docker was
empty before each run and the one-minute starting loads were 3.29, 3.87 and
3.47. Native images were pinned to these index digests:

- Redis: `redis:7.4-alpine@sha256:7f7d30b7fdd09467bac58198a1f166dd69789d348d4fe859cccb20e0cf287fbe`.
- PostgreSQL: `postgres:17-alpine@sha256:f9cf3e1f0066f0eb0c48707d864f0ac5941e9ff454a072077d97a4d278d07d73`.

Over the three runs, the failed master's slots had no writable master for
2.21–2.87 s when the process was killed and 2.25–2.54 s when it was paused, the
time the fixture's cluster needs to detect the failure and promote the replica.
Every error was a documented `503`, none on the fail-open `public` endpoint.
Recovery times are measured from the moment the promoted replica accepts
writes; the table gives the range over the three runs.

| Endpoint | Master killed (ms) | Master paused (ms) |
| --- | ---: | ---: |
| `public` | 153–202 | 44–249 |
| `deny` | 146–200 | 43–312 |
| `profile` | 50–174 | 123–207 |
| `jwt` | 52–218 | 44–159 |
| `api_key` | 51–217 | 107–197 |
| `oauth` | 43–170 | 117–261 |
| `userinfo` | 46–227 | 126–315 |
| `iam_ingress_deny` | 39–56 | 155–352 |
| `gateway_ingress_deny` | 47–61 | 156–355 |

The last two rows come from the second process, which receives only these
probes. A killed master closes its sockets and both processes recover within a
few hundred milliseconds. A paused master keeps them open: Stargate probes a
socket after one second without replies and replaces it when the probe stays
unanswered for another second, and the cluster client then reads the new
topology. The process under load completes these steps during the outage. A
process with only occasional traffic starts them with its first request after
the promotion. The bench probes that process from the recovery reference to the
end of the scenario: until the recovery bound a response may be healthy, a
`200` without allowance headers within the ingress budget, or its documented
ingress `503` within that budget; from the bound on every response must be
healthy. Its recovery stays within the five-second bound
([Redis topologies](redis-topologies.md#failover)).

Each Cluster pool entry follows the topology on its own. Until every entry has
replaced a silent socket, a process under load can still answer the documented
`503` for about two seconds after its first success; the recovery bound covers
that window, and the bench fails on any other response.

## Durable store cleanup

The default `durable-cleanup` scenario caches a target user's session and API key,
stops Redis, deletes the user through a SQL-backed admin key and verifies the
mutation committed while the revocation returned `503 auth.state_unavailable`.
It checks the pending backlog in health, restarts Stargate while Redis remains
down, then starts a second Stargate process sharing SQL. After Redis recovers,
the workers drain the queue, both cached credentials are gone and the deleted
key cannot authenticate. PostgreSQL claim tests also hold one execution open
and verify another worker cannot own that same row. The `recovery` Rust tests
exercise constructor retries with a lost EVAL reply and fresh generation values.

## Sentinel failover

The default run also includes `sentinel-failover` and
`sentinel-silent-failover`, using one primary, two replicas and three Sentinel
processes. Sentinel and Redis have separate authentication. The same load,
budget, fail-closed security-state, session retention and confirmed-logout
checks used for Cluster run against the production Sentinel pool. Recovery is
measured from the first Sentinel announcement of the promoted primary, the first
time a conforming client can discover it. The thresholds remain one second for
the first traffic check and five seconds for every endpoint. One persistent
connection per Sentinel polls every 10ms, independently of Stargate. The JSON
records both monotonic timestamps in `failover_timestamps.writes_accepted` and
`failover_timestamps.first_announcement`, plus each Sentinel's announcement.
`failover_timestamps.sentinel_watch` lists the configuration epoch and announced
address reported by every Sentinel, sampled on each change and at least every
500ms until the scenario ends. It therefore covers the whole window after
recovery: a second promotion or an epoch reset appears with its timestamp, which
distinguishes it from a slow recovery. Because Sentinel only advances the epoch
after a failover is visible, a stable lowered epoch in that list indicates a
reset of the Sentinel fleet.
`failover_timestamps.sentinel_watch_errors` keeps any per-Sentinel watcher
errors next to those samples.
`recovery_reference` identifies the clock used by `recovery_by_endpoint_ms` and
`recovery_seconds`. `disturbance_seconds` still ends at the first accepted write.
The returning old primary must replicate from the primary currently announced
by Sentinel, including when another election happens during its return. It
denies writes to Stargate's ACL user; the bench requires an empty ACL log and
no Stargate connections there after recovery.

Run only these scenarios with `--scenarios sentinel-failover,sentinel-silent-failover`.

### Measured results

On 2026-12-04, five alternating runs of each Sentinel scenario passed on an
Apple M1 Pro (macOS 27.2.1), using the cluster debug binary. Spotlight was
disabled, Docker was empty before each run, and the one-minute starting load
was 3.15–3.96 (limit below 4). Native images were pinned to these index digests:

- Redis: `redis:7.4-alpine@sha256:7f7d30b7fdd09467bac58198a1f166dd69789d348d4fe859cccb20e0cf287fbe`.
- PostgreSQL: `postgres:17-alpine@sha256:f9cf3e1f0066f0eb0c48707d864f0ac5941e9ff454a072077d97a4d278d07d73`.

The first successful traffic check finished 39–94ms after the first Sentinel
announcement for a killed primary, and 28–163ms for a paused primary. Every
endpoint recovered within 530ms, including the second process that receives
only occasional ingress probes. The table gives the range over five runs,
measured from the first announcement rather than from write acceptance.

| Endpoint | Primary killed (ms) | Primary paused (ms) |
| --- | ---: | ---: |
| `public` | 54–121 | 28–164 |
| `deny` | 39–94 | 77–163 |
| `profile` | 54–93 | 68–172 |
| `jwt` | 54–98 | 67–141 |
| `api_key` | 54–97 | 132–172 |
| `oauth` | 50–97 | 33–155 |
| `userinfo` | 54–92 | 51–177 |
| `iam_ingress_deny` | 75–104 | 465–523 |
| `gateway_ingress_deny` | 85–114 | 481–530 |

The fixture had no writable primary for 1.32–1.41s after a kill and 1.66–1.84s
after a pause. The first Sentinel announcement followed write acceptance by
757–874ms. Those two instants are recorded separately; the one-second and
five-second recovery bounds apply from the announcement.

The maximum observed outage latencies were 262ms for fail-open public traffic,
259ms for deny traffic and 1012ms for security-state reads, within the shared
250ms and 1000ms budgets plus the bench's 40ms HTTP allowance. Public traffic
always returned 200; deny errors were the documented 503. No sample returned
500 or a security-state 401. Confirmed logout and replicated sessions survived,
quota and rate buckets were charged once after recovery, dispatched upstream
requests completed, and the returning old primary had no Stargate connections
or denied write attempts.

### Reachable isolated primary

The two isolated-primary scenarios partition by Redis authentication, without
privileged containers or host firewall changes. Sentinel and replicas use the
fixture's `default` user; Stargate uses the separate `stargate` data user.
The fixture disables `default` on the old primary and kills that user's existing
connections, cutting both Sentinel control and replication while preserving
Stargate's healthy data sockets. The old primary still reports `ROLE master` and
answers `PING`. Only the guarded variant requires a replica for writes. Restoring
`default` heals the partition after all assertions have run.

A second Stargate process shares the first process's SQL database and signing
settings, but connects directly to the future primary. Its logout starts as soon
as the replica accepts writes, before waiting for old socket closure, and removes
a replicated session only on the new primary. The fixture verifies that the
stale session still exists on the isolated old primary while the original
Stargate process rejects it within 750ms of the first Sentinel announcement.
It separately checks that old sockets
close within 750ms of the first Sentinel announcement (plus the existing 40ms
HTTP/scheduler margin). After detection it denies writes by the Stargate user
on the old primary, checks that user's ACL log for attempted writes under
continued load, and checks that none of its sockets reopens there. Authentication
failures from the intentionally isolated Sentinel user do not count as Stargate
write attempts. The load checks the usual one-second first traffic recovery and
five-second endpoint recovery from the first announcement.

Reports include `old_primary_closed_ms` and `revocation_visible_ms`, both measured
from the first Sentinel announcement, plus `failover_timestamps.revocation_written`,
the existing announcement and write-acceptance timestamps, and the same
`sentinel_watch` epoch and address samples. These are correctness checks of
bounded failover behavior, not throughput or p99 comparisons.

## Audit delivery

Four more scenarios check that archive acknowledgements
([Audit events](audit-events.md#archive-acknowledgements)) keep every audit
event across a Redis data loss, and that a stopped archive causes no copies.
They are not part of the default run:

```bash
cargo build --features cluster
python3 benches/scripts/redis_failures.py \
  --redis-image redis:7.4-alpine \
  --postgres-image postgres:17-alpine \
  --scenarios audit-empty,audit-cluster-failover,audit-sentinel-failover,audit-archive-stalled
```

| Scenario | Fault |
| --- | --- |
| `audit-empty` | One Redis instance without persistence is stopped and started again empty. |
| `audit-cluster-failover` | The 3+3 Cluster master that owns the raw stream is killed and its replica is promoted. |
| `audit-sentinel-failover` | The Sentinel primary is killed and one of its two replicas is promoted. |
| `audit-archive-stalled` | The archive stops while Redis keeps every entry, a backlog builds up, then the archive resumes. |

The bench runs its own archive. It reads `audit.raw` through the `archive`
consumer group, which Stargate protects through
`AUDIT_STREAM_CONSUMER_GROUPS`, and records each `event_id` with the SHA-256 of
its payload. It writes the acknowledgement to `audit.acks.stargate` before it
acknowledges the raw entry: `stored` for a new event, `duplicate` for the same
hash, `dead_lettered` with `hash_conflict` for a different one. A missing group
is recreated from `0`. Its records stand for the archive's own database, so
they survive the Redis loss.

Each loss scenario runs twice, on fresh Redis containers and a new Stargate
process sharing the bench's PostgreSQL: first without acknowledgements, then
with `AUDIT_ACK_STREAM` set. Three events are archived first. The archive then
stops, three events are published and replicated, replication is cut, and the
archive reads them on the primary alone; the promoted replica delivers them
again. With the archive stopped once more, five events are published that only
the failing Redis holds. The fault follows: the instance is emptied, or the
primary is killed while its replicas, paused and disconnected before those five
events, resume. Three events are created during the fault, then Redis recovers
and the archive resumes. A failover with intact replication loses nothing,
which is why the replicas stop replicating first.

Without acknowledgements at least one event must be lost, and only among the
five in transit; otherwise the fault proved nothing and the scenario fails.
With acknowledgements every outbox row must reach the `archived` state within
20 s, every event in transit must have been sent again, and every archived hash
must equal the SHA-256 of the row's payload. The scenarios shorten the waits to
seconds: `AUDIT_ACK_TIMEOUT_SECS=2`, `AUDIT_ACK_BACKOFF_MAX_SECS=4` and
`AUDIT_RELAY_INTERVAL_MS=200`. Because the archive's group is protected, a
resend also waits for the raw stream boundary's observation delay and clock
margin, two seconds each with this timeout.

`audit-archive-stalled` runs two Stargate processes sharing PostgreSQL and one
Redis, as two replicas would, with `AUDIT_STREAM_MAXLEN=1000`,
`AUDIT_RELAY_BATCH=50` and `AUDIT_REPUBLISH_BATCH=10`. After the first events
are archived the archive stops, 400 events are created, and one more follows
about every half second for 12 s, well past the acknowledgement timeout. During
the stall every event must be published exactly once, both relays must report
`running`, and the stream must never hold more entries than there are outbox
rows. Resending the queued events would take the stream to 800 entries, where
publication pauses. The archive then resumes, reading ten entries at a time
with a 100 ms pause, so the backlog takes several relay cycles. Every event must
become archived with a matching hash and a single send, both relays must still
report `running`, and the archive must receive no copy.

Each audit scenario's report entry adds an `audit` object with one entry per
variant (`unacknowledged`, `acknowledged`): `created`, `in_transit`,
`created_during_fault`, `archived`, `lost`, `republished` (sends after the
first, over all rows), `duplicates` (`duplicate` outcomes written by the
archive), `fault_seconds` (from the fault until Redis accepts writes) and
`seconds_to_last_archived` (from the fault until the last event is archived and,
with acknowledgements, marked in SQL; `null` when events were lost). The stalled
scenario has only the `acknowledged` entry, which adds `backlog`,
`max_stream_length` and `stall_seconds` and measures `seconds_to_last_archived`
from the archive's resumption.

### Measured audit results

On 2026-12-20, three consecutive runs of the four audit scenarios passed on an
Apple M1 Pro (macOS 27.3) with Docker 29.10.2, using the cluster debug binary.
The host also ran unrelated containers; the one-minute load at the start of
the runs was 11.8, 5.9 and 3.3. No run left a container or volume behind.
Native images were pinned to these index digests:

- Redis: `redis:7.4-alpine@sha256:7f7d30b7fdd09467bac58198a1f166dd69789d348d4fe859cccb20e0cf287fbe`.
- PostgreSQL: `postgres:17-alpine@sha256:84962f84a57fd2e6333de040999ad81cb6497e10bbf428579955fec06c5db325`.

Each loss scenario created 20 outbox rows, including the setup's own events:
five in transit and three during the fault. The table gives the values of the
three runs; times are ranges in seconds, measured from the fault.

| Scenario | Lost without acknowledgements | Archived with acknowledgements | Republished | Duplicates | Fault (s) | Last archived (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `audit-empty` | 5 of 20 | 20 of 20 | 5 | 0 | 0.45–0.54 | 5.24–5.34 |
| `audit-cluster-failover` | 5 of 20 | 20 of 20 | 5 | 3 | 2.21–2.73 | 5.55–7.52 |
| `audit-sentinel-failover` | 5 of 20 | 20 of 20 | 5 | 3 | 2.30–2.33 | 6.02–6.24 |

Without acknowledgements every event in transit was lost and nothing was sent
again. With them, each event in transit was sent once more and archived with
its payload hash; the three duplicates are the events the archive had already
confirmed on the failed primary, delivered again by the promoted replica.

In `audit-archive-stalled` the stall lasted 12.2–12.8 s and created 427–428
rows, 400 of them in the backlog. The stream held at most 420–422 entries, no
row was sent twice and both relays reported `running` throughout. After the
archive resumed, the last row was archived 5.02–5.16 s later, with no
duplicate or copy received by the archive.

The relay's live tests (`python3 benches/scripts/test_audit_relay.py`) cover
the order in which the relay updates SQL before it removes acknowledgements
from its group with XACK: acknowledgements read before a failed SQL update stay
pending in the group and mark the rows on the next cycle.
