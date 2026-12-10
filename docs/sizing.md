# Cluster sizing

This reference run measures three cluster replicas behind Traefik, with real
PostgreSQL and Redis over verified TLS and an external load generator. It is a
starting point for budgets and regression comparisons, not a production throughput
promise. Re-run on the intended hardware with representative identities, routes
and backends. Workload mixes, expensive historical password hashes, slow clients,
MFA, network distance and observability overhead change these numbers.

## Reference environment

Recorded on 2026-11-03, from source based on `bf62a08` with bounded password hashing
and strict pool settings. [Machine-readable results](../benches/results/cluster-sizing.json)
include the changed Rust-source fingerprint, all 38 stages, per-replica CPU/memory
samples, SQL pool usage, hashing activity, error counts and Redis latency samples.

| Component | Configuration |
| --- | --- |
| Hardware | Apple M1 Pro; Docker VM: 10 vCPUs, about 7.65 GiB RAM, ARM64 |
| Topology | One control-plane node, three workers, three Stargate replicas; singleton SQL, Redis, backend and collector fixtures |
| Runtime | Release build with Rust 1.99.1; k3s 1.34.3; Traefik 3.5.1 |
| Dependencies | PostgreSQL 17.6, Redis 7.4.2, Collector Contrib 0.111.0, Node.js 22.18.0 load client/backend |
| Stargate resources per pod | Request 250m CPU / 512 MiB; limit 2 CPUs / 1 GiB |
| Password work | Concurrency 2; Argon2id 19,456 KiB, 2 iterations, parallelism 1 |
| Pools | SQL maximum 20; Redis connections 4, per replica |
| Transport | Verified TLS to Traefik; HTTP backend over mTLS with signed internal context |
| Observability | Traces/logs/metrics enabled; OTLP debug collector; metric export every second |
| Generator | One external Docker client/IP; open-loop arrivals, 15-second stages, at most 512 in-flight operations |
| Capacity-test admission | Stargate ingress burst 10,000, refill 1/ms; Traefik backstop disabled; policy ceilings raised |

The sizing image explicitly selected Rust 1.99.1 because Cargo 1.96.0 rejected
the workspace's inherited feature declarations before compilation. The workspace
declarations have since been corrected, and the Dockerfile now builds with the
same Rust 1.99.1 toolchain.

CPU comes from metrics-server averaging windows, typically 10–20 seconds; adjacent
stages can overlap in those samples. SQL/activity gauges are sampled at one second,
so a brief peak can be missed. No host compilation ran during the capacity ramps.
The generator's initial unconditional zero-delay sleep imposed an artificial
1 ms floor; that gateway sample was excluded and its high-rate stage rerun after
fixing the timer. `generator.capacity` counts operations **not sent**, separately
from actual server errors. Generator schedule lag remains in the artifact.

## Workloads and observed ceilings

The table shows the last tested stage without errors and below the p95 threshold:
200 ms for HTTP/WebSocket, 1,500 ms for password login/OAuth. It is not an isolated
hardware maximum. An operation is one gateway request, one password login, one
complete OAuth flow, or a discovery **and** JWKS pair. WebSocket latency is frame
round-trip time, with one message per connection per second.

| Workload | Last clean offered stage | Completed operations/s | p50 / p95 / p99, ms | First failing offered stage |
| --- | --- | --- | --- | --- |
| JWT gateway | 500/s | 499.91 | 4.49 / 12.31 / 29.32 | 1,000/s: 68 `503 gateway.overloaded`, 194 not dispatched |
| JWT gateway + rate limit + quota | 250/s | 250.02 | 4.66 / 8.15 / 14.52 | 500/s: 145 `503 gateway.overloaded`, 1,185 not dispatched |
| Password login | 100/s | 92.64 | 129.47 / 1,024.10 / 1,209.64 | 200/s: 55 `503 iam.overloaded`, 978 not dispatched |
| Authorize → code → token → refresh | 400/s | 399.64 | 19.47 / 43.89 / 123.28 | 800/s: 4,327 `429 iam.ingress_rate_limit_exceeded`, 573 not dispatched |
| Discovery + JWKS | 500/s | 500.00 | 1.70 / 2.96 / 6.26 | 1,000/s: 3,586 `429 iam.ingress_rate_limit_exceeded`, 75 not dispatched |
| WebSocket | 500 connections | 466.39 messages/s, including setup | 16.19 / 26.70 / 32.83 | 1,000 concurrent handshakes: 15 HTTP 503 handshake failures |

OAuth uses a preauthenticated native session, a first-party public client with
PKCE S256 and `openid offline_access`, then exchanges and rotates the refresh
token. Password login creates a new native session each time, using the correct
password without MFA. Browser rendering, consent and email delivery are excluded.
WebSockets open concurrently: the failing stage measures handshake pressure as
well as active sessions; it is not a hard steady-connection limit.

Discovery performs two HTTP calls per operation; OAuth performs three. Their
high-rate ceilings include the identity plane's per-client ingress allowance,
and the short OAuth stages can consume burst capacity. Do not project the 400-flow/s sample to
an indefinite single-IP rate. Likewise, no conclusion about unlimited public
endpoint throughput follows from a rate-limited result.

The password overload stage observed at most two executing hash jobs per replica,
about 5.06 seconds at p95 and a sampled pod-memory peak of **466.2 MiB**, below the
1 GiB limit. Overload did not lock the account: subsequent valid login succeeded.
Cancellation tests additionally verify that abandoned requests retain their
blocking-work permits until computation finishes. The active Argon2 allocations
alone are only `2 × 19456 KiB = 38 MiB`: allocator retention, pending requests,
JWT/session handling and telemetry require substantial additional headroom.

## PostgreSQL connections

Budget capacity, not just observed connections:

```text
(server replicas + rollout surge) × DB_POOL_MAX
  + concurrent Job pools × Job DB_POOL_MAX
  + other clients
  ≤ max_connections - reserved/headroom
```

The PostgreSQL notification listener reserves one connection **inside** each
server pool; do not add a second connection outside the pool. Migrations, bootstrap
and configuration-import processes have separate pools. Include old replicas
while a rollout is active and any overlapping maintenance/administration work.

With the defaults and three replicas, servers alone can use `3 × 20 = 60`.
Conservatively allow one surge replica and two Job pools: `4 × 20 + 2 × 20 = 120`.
A PostgreSQL maximum of 150 with 20 connections held back leaves room for that
budget. The production overlay explicitly keeps pool maximum 20; the highest
sampled per-replica usage was 10, including the listener. Sampling can miss peaks,
so the run does not justify shrinking the pool to its sampled maximum.

Do not enable HPA without recalculating this budget. For example, six replicas
and the default 25% surge can mean eight server pools; with two Jobs the ceiling
is `8 × 20 + 2 × 20 = 200`, before headroom. A maximum of 240 with 20 held back
covers that example. Set the CNPG parameter and connection reservations in the
operator's database manifests; the Stargate chart does not configure CNPG.

## Redis connections and memory

`REDIS_POOL_SIZE` defaults to 4: three replicas maintain 12 selected-store
connections. With `REDIS_MODE=cluster` each pool entry holds one connection per
node, so a 3+3 cluster serves 72. The store, traffic limiter and audit relay share these pools;
diagnostics and external consumers add their own connections. Test Redis TLS
latency under load, not just TCP reachability. The reference artifact contains
continuous min/max/mean/sample-count observations from the Redis TLS endpoint.

Measured `MEMORY USAGE` on real stored MessagePack records:

| Record | Bytes |
| --- | ---: |
| Native subject | 112 |
| Native refresh rotation | 128 |
| One-session user index | 176 |
| Directory share per session | about 182 |
| Native session total | about 598 |
| OAuth refresh family | 416 (200 sampled records) |
| Pending authorization code | 392 |

Assume one native session, one OAuth family and one pending authorization code
per active user: about **1,406 bytes/user** of measured record storage. That gives
**13.4 MiB for 10,000 users** or **134.1 MiB for 100,000 users**. Reserving twice
that data estimate gives about 27 / 269 MiB, **before** Redis baseline memory,
additional key/expiry dictionaries, client/output buffers, replication, AOF
rewrite/fork overhead and operating-system headroom. The run's Redis RSS/used
memory ratio was about 1.71; it is not a universal fragmentation factor.

User count alone is insufficient: multiply by sessions per user, applications
with refresh families, pending-code issuance rate × TTL, revocation/login-guard
keys and audit retention. Linked clients, claims and scopes change record sizes.
Keep audit-stream capacity and consumer outages in the separate Redis budget;
never derive the server memory limit directly from this small-session estimate.

Run Redis with `maxmemory` set and `maxmemory-policy noeviction`, as described
in [Redis state keys](redis-keys.md#memory-policy): an eviction policy can
delete sessions and revocations.

## Edge store memory

The edge profile keeps sessions, revocations, OAuth state and every limit
counter in the process, bounded by `STORE_MAX_MEMORY_MB` (default 256). The
bound counts the store's estimate of each entry, its map slot, key and value:

| Entry | Estimated bytes | Entries per MiB |
| --- | ---: | ---: |
| Ingress bucket, IPv4 address or IPv6 /64 | 156–163 | about 6,500 |
| Password attempt counter, unknown identifier | 231–249 | about 4,300 |

Sessions and OAuth records weigh about their MessagePack size from the Redis table
above, plus some 150 bytes of slot and key each. Size the bound from the live
state: active sessions and OAuth families, pending codes, plus five minutes of
sign-in attempts and the ingress buckets of the distinct client networks seen
within their refill time.

At the bound the store refuses new entries, like Redis with `noeviction`. Sign-in
attempts with random identifiers create about 480 bytes of counters each, which
live five minutes; one client network may make 20 such attempts in five minutes.
About 1,900 attempts per second from some 28,000 IPv6 /64 networks, fewer than
one /48, keep 256 MiB full. While the store is full, new sign-ins, OTP and MFA
challenges and OAuth flows answer `503`, and new ingress buckets follow
`on_store_error`; existing sessions and revocations keep working. A rate limit
in front of Stargate bounds how fast one source fills the store.

The bound is an estimate, not the process's resident memory. The expiration
index is outside that estimate: it owns another copy of each expiring key and,
for hash-field deadlines, the key and field names. Deadlines share second-wide
buckets instead of a set per distinct millisecond. Allocator and hash-table
overhead, request buffers and Argon2 work also come on top: keep the container
limit well above `STORE_MAX_MEMORY_MB`. The chart's default limit is 1 GiB.
Rounding delays sweep eligibility by at most 999 ms; reads still enforce the
exact deadline. The server sweeps every second, so also budget for expired
state awaiting its next tick and for scheduling, contention and due-batch work.

The [counting-allocator measurement](gateway-performance.md#memory-outside-the-admission-estimate)
shows why the index needs a density-specific allowance outside that estimate.
A counting allocator measured 200,000 ingress-style counters with 47-byte
keys and a 151 B/key admission estimate. Live heap without expiry is
177.25 B/key. The same fixture was counted with one shared deadline and with
1, 10, 100 and 1,000 ms between consecutive deadlines, three repeats per case.
These are live requested allocation bytes, excluding allocator size-class
rounding and fragmentation. Rates below count the whole store, across the
index's 64 shards.

| Deadline spacing | Deadlines/s across the store | Heap B/key | Added index B/key |
|:--|--:|--:|--:|
| One shared deadline | — | 257.25 | 79.99 |
| 1 ms | 1,000 | 272.45 | 95.20 |
| 10 ms | 100 | 338.23 | 160.98 |
| 100 ms | 10 | 425.11 | 247.86 |
| 1,000 ms | 1 | 439.64 | 262.39 |

The **95.20 B/key** value applies to dense deadlines: about **1,000 per
second**, or 200,000 over 200 seconds, about 15 per second-wide set per shard.
At 100 per second the index adds 160.98 B/key; at 10 per second it adds
247.86 B/key, and at one per second it adds 262.39 B/key. Sparse deadlines
often leave a key in its own set, so grouping by second saves little there.

Ingress buckets renew their TTL on every request and can have dense deadlines
when many client networks are active. Long-lived session records, refresh
families and recognized-network entries can instead have sparse deadlines;
use the sparse rows when sizing that state, rather than a universal 95 B/key
allowance. Cost also depends on key length. Hash-field indexes own both key
and field names, so this counter fixture does not bound their per-field cost.

At a full mixed store with a 255.94 MiB estimate, the same-window comparison
measures median RSS of **410.39 MiB** for the base and **507.09 MiB** for the
final candidate: RSS/estimate **1.603 → 1.981**, about 96.70 MiB more.
Whole-process RSS includes the benchmark client and server; 1.981 is an
observed ratio, not a universal multiplier or a process-memory cap. Budget
above the store estimate for the index, other live work and allocator state.


## Pod resources and scaling

The production overlay keeps request 250m CPU / 512 MiB and limit 2 CPUs / 1 GiB,
with `PASSWORD_HASH_CONCURRENCY=2`, SQL maximum 20 and Redis pool 4. These are
initial values validated by the reference run, not an SLO guarantee. Long soaks
and larger user profiles are still required on the target installation.

The CPU request is appropriate for a primarily gateway workload in this sample.
For sustained password-heavy traffic, reserve more CPU: the failed login stage
reached about 1.8 cores per pod, and the clean 100-login/s stage about 0.95 cores.
Concurrency must fit both CPU and memory; `available_parallelism()` alone is not
a memory plan. Leave room beyond `concurrency × ARGON2_MEMORY_KIB`, including
higher historical hash costs used during verification/history checks.

For CPU-bound authentication, start evaluating HPA around 70% CPU utilization
with at least three replicas, after checking the PostgreSQL/Redis/backend budget.
HPA CPU percentage is relative to **requests**, not limits: 70% of 250m is 175m.
An IAM-heavy deployment may need a higher request as well as more replicas.
Scaling gateway replicas does not fix an overloaded backend, collector or Redis.
Track `stargate.iam.password_hashing.rejections` excluding `rehash_skipped`, pool
utilization, admission errors and p95/p99 while tuning.

## Per-network limits

Several limits count requests or attempts per **client network**: the IPv4
address, or the IPv6 address truncated to the receiving listener's prefix (/64
by default; `IPV6_PREFIX` or `LISTENER_<NAME>_IPV6_PREFIX`, see
[Listeners](listeners.md)). Everyone behind one corporate NAT, VPN or office
egress shares them, as do all hosts of one IPv6 /64. Set each listener's trusted
proxies (`trustedProxies` in the chart) to the actual Traefik or load-balancer
peers, so Stargate counts the resolved client instead of charging everybody to
the proxy address. Do not trust arbitrary Internet-supplied forwarding fields.

### Ingress: flood defense per network and plane

`ingress.limit` is checked before any credential is read or any route is
matched. Its bucket belongs to one client network **and one plane**: gateway,
identity and admin requests from a network each charge their own bucket, all
with the same named limit and shared across replicas through the state store.
A flood on the gateway therefore never spends a network's sign-in allowance.

Ingress defends against floods from one network; it cannot tell apart the users
behind an address and does not share capacity among them. The limits that run
after authentication do: the `default` limit and `rate_limit`/`quota` policies
count each authenticated subject (or organization) separately, and
authenticated admin principals charge their own `default` bucket. A gateway
request without an authenticated subject charges no implicit `default` limit: on
a route without a `rate_limit` policy only ingress bounds its network. The
seeds' `default` (burst 100, 1/s) is a per-user budget, so an anonymous route
that needs a tighter network cap than ingress takes a `rate_limit` policy sized
for it.

The code default, the chart, the quickstart and the examples in
[Config v1](config-v1.md) use **burst 600 and 200 requests/s** per network and
plane (`max_burst: 600`, `replenish_1_per: 5ms`). They come from this reference
office:

| Input | Value |
| --- | --- |
| People behind one address | 500, all signing in within 10 minutes |
| Identity requests per browser sign-in | 15 with a cold cache (page, scripts, stylesheets, favicon, API calls); 3–4 once the hashed assets are cached |
| Arrival peak | 3 × the average arrival rate |
| Active gateway users | 200, one request every 2 seconds on average |
| Heaviest page load | 30 gateway requests |

Size with the cold-cache figure: a release that changes the hosted apps renames
their assets, and every browser downloads them again.

1. Identity plane at the peak: 500 sign-ins ÷ 600 s × 3 × 15 requests =
   **37.5 requests/s**.
2. Gateway plane: 200 users × 0.5 requests/s = **100 requests/s** on average.
   The admin plane carries operator traffic only and stays far below both.
3. One specification serves every plane, so it must hold the busiest: the
   gateway. Twice its average leaves room for busy minutes and growth:
   **200 requests/s**, `replenish_1_per: 5ms` (1 s ÷ 200).
4. The burst absorbs requests that arrive together: a tenth of the active users
   opening the heaviest page at the same moment, 20 × 30 = **600 requests**. On
   the identity plane the same burst admits 40 cold sign-ins at once, while the
   peak brings 2.5 per second.

The allowance has a cost: one network can drive each plane at 200 requests/s.
In the reference environment above that is 40% of the last clean JWT gateway
stage (500/s), so a single flooding network cannot saturate that gateway on its
own, but a few can, and an attack from many networks passes any per-network
limit. Size replicas for the expected offices plus a flooding network, keep
network-level or CDN protection for distributed attacks, and lower the
allowance where no large group shares an address (for example a consumer
service whose users connect over IPv6 from home). Password hashing has bounds
of its own: the login guard limits failed attempts per network (below) and
`PASSWORD_HASH_CONCURRENCY` caps concurrent hashing.

### Recomputing for a larger office

Replace the reference figures with measured ones: requests per sign-in and per
page from the browser's network panel or the access logs, active users from the
busiest hour.

```text
identity peak   = sign-ins ÷ arrival window × peak factor × requests per cold sign-in
gateway average = active users × requests per user per second
rate            = 2 × max(identity peak, gateway average)
replenish_1_per = 1 s ÷ rate, rounded down to whole ms or us
max_burst       = active users ÷ 10 × requests of the heaviest page
```

Keep `max_burst` at least as large as the cold sign-ins expected in the same
second times their requests. For 2,000 people of whom 800 use the gateway at the
busiest hour, with the same per-user figures:

- identity peak = 2,000 ÷ 600 × 3 × 15 = 150 requests/s;
- gateway average = 800 × 0.5 = 400 requests/s;
- rate = 2 × 400 = 800 requests/s: `replenish_1_per: 1250us`;
- burst = 80 × 30 = 2,400: `max_burst: 2400`;
- Traefik backstop (below): `average: 1600`, `burst: 4800`.

Raise the backstop and the resource budget together with ingress, and check the
cluster against the new per-network rate.

### Traefik backstop

The chart's `traefik.rateLimit` applies to every identity, API, admin and gRPC
router, before the admin allow-list. It keeps limiting while Stargate's traffic
limits fail open on store errors. Its default (disabled) and the production
overlay use **400 requests/s, burst 1200**: twice Stargate's ingress allowance.
One router can carry more than one plane (the identity host also serves the
admin plane without a separate admin route, and it reaches gateway routes), so
the backstop admits two full planes and Stargate's shared, plane-aware limit
answers first. It also holds the reference office's whole traffic on one router:
2 × (37.5 + 100) = 275 requests/s.

Traefik's memory state is **per IP, per router, per Traefik instance**: the same
Middleware name does not share its bucket across routers. In the measured 3.5.1
release, exhausting two tokens on the identity route still left two on the API
route from the same client. This follows from Traefik's
[per-handler construction](https://github.com/traefik/traefik/blob/v3.5.1/pkg/server/middleware/middlewares.go)
and [local bucket allocation](https://github.com/traefik/traefik/blob/v3.5.1/pkg/middlewares/ratelimiter/in_memory_limiter.go).
The chart creates R routers as follows:

- Identity: 1.
- Ordinary API: 1 when `apiHosts` is nonempty, combining all API hosts.
- Admin: 1 on `adminEntryPoint` when it is set; otherwise 1 for a separate
  `adminHost`, or 1 for the protected paths when the allow-list is enabled or
  the listeners split the admin plane.
- gRPC: 1 per API host when `grpc.enabled` is true.

The admin allow-list still rejects outside IPs with `403`: its router contributes
only to the theoretical maximum for those IPs and never grants admin access.
For N Traefik instances, one IP can reach **average × N × R** in total, but only
**average × N** for a group of endpoints on one router (for example login and
token endpoints on the identity router). Rates are per configured `period`;
aggregate burst bounds similarly multiply `burst` by N and R. During a store
outage, with Stargate's limits failing open, that is 400 × N requests/s per
router from one address: the price of admitting an office, and another reason
to keep volumetric protection at the network edge.

Keep both `average / period` and `burst` at least twice Stargate's ingress rate
and burst, and raise them whenever the ingress allowance grows. These are
per-IP safeguards: an attack from many IPs can exceed any such limit and requires
network-level or CDN protection.

Established WebSocket frames consume no HTTP admission tokens.

### Limits that do not depend on the configuration

These fixed limits are set in the code; neither the gateway document nor an
environment variable changes them:

- **Password attempts**: 20 per client network in five minutes, and 5 per
  account and network. A correct password refunds its attempt, so only failures
  and attempts in progress count. A browser that presents a valid device cookie
  for the account consumes neither counter: it has its own fixed window of five
  failures in five minutes, so colleagues behind one address do not block each
  other. Without a valid cookie both counters apply as before. An office reaches
  the network limit when more than 20 passwords are mistyped in five minutes,
  for example 500 sign-ins in five minutes with 4% of them mistyped, or one
  client retrying a stale password. See
  [Password login guard](config-v1.md#password-login-guard).
- **Passwordless sign-in codes**: 30 code requests per client network in five
  minutes, and 5 per address and network, besides the 10 emails per address and
  hour. One network can start at most 30 passwordless sign-ins every five
  minutes, 360 an hour.
- **Login MFA and step-up codes**: 10 code requests per user in five minutes,
  across all client networks and shared by the two flows. They do not consume
  the 30 passwordless codes per network, which only passwordless sign-in
  charges.

### Store outage experiment

The experiment predates the current defaults. It used one identity route and
one Traefik instance at 100 discovery/JWKS operations/s for 20 seconds, with
Stargate 10/s + burst 100, 250ms store-check timeout and
`on_store_error: allow`:

- Redis healthy: 300 operations failed with Stargate's IAM ingress code and
  1,648 with a Traefik 429; 52 complete operations succeeded.
- Redis actually stopped: zero Stargate ingress-limit denials, 1,992 Traefik 429
  failures and eight complete operations succeeded. Every operation performs two
  requests; partially successful operations still count as failures.
- Redis restarted successfully and a public IAM request returned 200.

This tests the independent limiter during a bounded outage, not availability
through every outage. Readiness checks SQL and lifecycle state; Redis does not
gate readiness. Fail-open traffic checks do not relax session/OAuth security-store
requirements. The disposable Redis fixture had persistence disabled; its restart
lost sessions. Production persistence and failover need their own verification.

## Repeating the workload

Use a disposable environment and an external client. The driver
[benchmark_cluster.mjs](../benches/scripts/benchmark_cluster.mjs) uses Node built-ins
for HTTP; the WebSocket case requires `ws` installed alongside it (the reference
fixture uses 8.22.0). TLS verification is always enabled. Credentials/configuration
come from stdin and output contains aggregate measurements, never tokens or bodies.

Create a private JSON input outside the repository, mode 0600, containing:

```json
{
  "scenario": "gateway",
  "identityOrigin": "https://identity.example.test",
  "apiOrigin": "https://api.example.test",
  "caFile": "/secure/test-ca.crt",
  "token": "<short-lived native session token>",
  "username": "<test account>",
  "password": "<test password>",
  "oauthClientId": "<first-party public test client>",
  "redirectUri": "https://client.example.test/callback",
  "rates": [5, 25, 100, 250, 500, 1000],
  "durationSeconds": 15,
  "latencyThresholdMs": 200
}
```

```sh
node benches/scripts/benchmark_cluster.mjs < /secure/workload.json > workload-results.jsonl
```

Choose `gateway`, `policies`, `login`, `oauth`, `discovery`, or `websocket`.
`gatewayPath`, `policyPath` and `websocketPath` override the default `/benchmark/`
paths. Install matching authenticated gateway routes; the policy route needs both
rate-limit and quota policies with ceilings appropriate for the experiment.
For OAuth, provision the redirect URI, authorization-code/refresh grants, the two
scopes and explicit first-party attribute; authorize uses the supplied session.
For WebSockets, rates are connection counts, with one message/s per connection.
The driver stops on an error, p95 threshold breach or excessive generator lag.

Raise client capacity with `maxInFlight` only when the generator has adequate
resources. Record server errors separately from `generator.capacity` skips.
Collect per-pod CPU/working-set memory with the metrics-server window, and export
SQL-pool/hash-activity gauges at a suitably short OTLP interval. Measure Redis
latency continuously during the workload (for example `redis-cli --latency --csv`
over verified TLS), with authentication supplied privately rather than in arguments.

For the outage experiment, restore ordinary ingress/backstop limits, measure the
public scenario, then stop only the disposable Redis deployment and repeat that
same workload. Record readiness alongside results, restore Redis in a finally/trap
handler, check recovery, and remove the environment and generated credentials.
The final stored artifact contains sanitized measurements; raw credentials and
private test state must never be committed.
