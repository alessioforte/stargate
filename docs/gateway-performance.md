# Gateway performance

Opt-in release workloads measure the gateway's latency, CPU, and memory costs
and verify that its work stays bounded. The recorded results below are a
regression reference from one development machine, not a production capacity
estimate or a latency target for deployments. To size a deployment, see
[Before sizing a deployment](#before-sizing-a-deployment).

## Reproduce

```bash
python3 benches/scripts/benchmark_gateway.py --seconds 3 --runs 3 --output /tmp/gateway.json
python3 benches/scripts/benchmark_gateway.py --seconds 3 --runs 3 --scenarios plain,context_signing,mixed_signing_short --output /tmp/signing.json
python3 benches/scripts/benchmark_gateway.py --seconds 15 --runs 1 --scenarios slow_mirror,status_failover,transport_failover,slow_failure,replay_saturation --output /tmp/sustained.json
python3 benches/scripts/benchmark_gateway_backends.py --verify --output /tmp/backends.json
python3 benches/scripts/benchmark_request_paths.py --output /tmp/request-paths.json
python3 benches/scripts/benchmark_gateway.py --verify --seconds 3 --runs 3 --output /tmp/combined.json
cargo bench --locked -p ctx --bench internal_context_signing -- --quick
```

`benchmark_gateway.py` runs the ignored release tests `gateway_release_workloads`
(`src/gate/performance/`) or, with `--verify`, `gateway_combined_verification`.
It starts ephemeral localhost servers inside the test, uses public test RSA
material and an explicit HS256 session secret, and runs a fresh process per
repeat. It uses only the memory store: it does not read the application's
`.env`, start the application, or write application state. Omit `--scenarios`
for the complete matrix.

`benchmark_gateway_backends.py` runs `cluster_backend_round_trips`
(`src/data/performance.rs`) and, with `--verify`, the Redis gateway correctness
test `cluster_gateway_redis_integration` (`src/gate/tests/cluster.rs`). It
requires Docker and creates disposable Redis/PostgreSQL containers from images
already available locally (`--pull=never`), publishes random ports on localhost
only, runs migrations in its new database, and removes its containers on
completion. Neither script uses a deployment database.

Both scripts inherit build settings and need the Rust dependencies installed.
Run one deployment profile at a time, with other builds and workloads idle, and
compare results only across identical fixtures and the release profile.

## Hardware and workload

Recorded 2026-10-05: Apple M1 Pro (MacBookPro18,1), 10 CPUs, 16 GiB RAM,
macOS 27.0.1, Rust 1.98.0. Gateway, load generator, and upstream fixtures share
one process and **two Tokio worker threads**; internal-context signing runs on
two dedicated CPU threads. Two Tokio workers are few enough to expose blocking
work on the runtime; they do not model the application's default worker count.

Each scenario uses 16 closed-loop clients, a connection warmup, and three repeats
of three seconds. Responses are 1 KiB, except streaming responses (three 1 KiB
frames separated by 1 ms). Session auth uses actual HS256 verification and memory
store subject/revocation reads. Context signing uses actual RSA-2048 and fresh
per-attempt tokens. The mixed signing case splits clients equally between signed
upstream calls and short local responses, alongside two continuous 1 KiB streams
and two WebSockets echoing every 10 ms. Background sessions must stay alive and
exchange data until the workload ends.

Status failover discards a paced 64 MiB 503 response with a 20 ms discard deadline;
transport failover uses a TCP endpoint that closes accepted connections. Slow
failure adds a 20 ms header delay. Slow mirrors time out against one-second
upstream delays. Reload prepares and activates a new snapshot every 100 ms.

The local budget profile is primary concurrency 32, mirrors 4, replay body
64 KiB, aggregate replay memory 1 MiB, response headers 100 ms, discard 20 ms,
mirror lifetime 200 ms, and body idle 1 s; other time/size settings keep the
`runtime` defaults. Slow mirrors and replay saturation carry 64 KiB GET bodies.
Primary saturation lowers primary admission to 2; replay saturation lowers replay
memory to 128 KiB. Ingress/resource token buckets have one-million capacity and
refill to avoid rate throttling. The signing pool has 2 workers, 32 queued jobs,
and a 50 ms deadline to start. The raw results include the configuration and
connection counts.

## Measurement scope

Latency starts at the driver call. Header latency ends when response headers
arrive; body latency includes collecting the complete response. Nearest-rank
percentiles cover all attempts, including overloads where present; successful
throughput is reported separately. Status `0` is a client transport/body error,
not an HTTP status. Early rejection during a 64 KiB upload can close the client
connection before the driver receives HTTP 503; application counters keep the
rejection reason. High rejection throughput is not useful service capacity.

CPU is process CPU time divided by wall time, normalized to one core (200% means
two cores). RSS includes the driver, fixtures, metrics, and retained latency
samples; it is not a standalone gateway memory figure. Resource/task sampling
runs every 10 ms, RSS approximately every 100 ms, so brief peaks may be missed.
`tracked_tasks_peak` covers gateway-owned mirror/WebSocket tasks; total Tokio
tasks also include clients, server connections, the SDK, and fixtures. Signing
threads are outside the Tokio task count. Hard semaphore/channel bounds, queue
tests, and end-of-case assertions complement these sampled peaks: every case must
return all primary/mirror/replay permits and end with zero tracked gateway tasks
after cancellation and a drain interval.

Route tests scan to the last matching router at 1, 100, and 1,000 routers for
nine matcher types. Their figures are average scan times within batches of 100,
not end-to-end request percentiles. Backend measurements are 1,000 sequential
application calls after ten warmups, including serialization, pool, and local
Docker network overhead; they are separate from gateway CPU results and do not
establish cluster throughput.

## Results

Tables show the median of three runs (not a percentile of pooled percentiles).

### Signing under live I/O

Signing runs on a bounded worker pool, so signed requests do not hold the Tokio
workers that serve unrelated traffic. All requests succeeded and the long-lived
sessions stayed active. Body latency in milliseconds and successful aggregate
throughput:

| Case | Requests/s | p50 / p95 / p99 |
| --- | ---: | --- |
| Plain upstream | 28,197 | 0.518 / 0.898 / 1.051 |
| Context signing | 1,333 | 11.999 / 12.280 / 12.665 |
| Mixed, all requests | 39,532 | 0.199 / 0.406 / 6.126 |

**Short-request p99 in the mixed case is 0.430 ms** (runs: 0.430 / 0.429 /
0.440 ms); it was 5.6 ms when signing ran on the Tokio workers. The aggregate
throughput is mostly short local responses, not signed-request capacity: signed
attempts in that case run at about 1,322/s. Process CPU is about 391% because
signing and unrelated I/O progress concurrently on separate threads; the
signing-only case uses about 222%, plain about 193%.

### Complete gateway matrix

| Scenario | Successful requests/s | Body p50 / p95 / p99, ms | Header p99, ms | CPU % | RSS peak, MiB | Total / tracked task peak | Replay peak, KiB |
| --- | ---: | --- | ---: | ---: | ---: | --- | ---: |
| `plain` | 32,414 | 0.470 / 0.759 / 0.986 | 0.985 | 194 | 32.3 | 86 / 0 | 0 |
| `streaming` | 2,067 | 7.589 / 9.398 / 10.136 | 1.864 | 58 | 34.0 | 118 / 0 | 0 |
| `authenticated_hs256` | 29,331 | 0.519 / 0.825 / 1.063 | 1.061 | 195 | 36.4 | 86 / 0 | 0 |
| `context_signing` | 1,325 | 12.001 / 12.305 / 14.139 | 14.137 | 220 | 37.7 | 84 / 0 | 0 |
| `mixed_signing_short` | 44,224 | 0.181 / 0.356 / 6.101 | 6.099 | 395 | 43.5 | 80 / 2 | 0 |
| `mirror` | 26,464 | 0.580 / 0.876 / 1.163 | 1.162 | 193 | 46.6 | 100 / 4 | 384 |
| `slow_mirror` | 21,834 | 0.700 / 1.096 / 1.388 | 1.385 | 197 | 53.2 | 134 / 4 | 256 |
| `status_failover` | 659 | 24.369 / 26.160 / 27.688 | 27.685 | 43 | 54.4 | 152 / 0 | 1024 |
| `transport_failover` | 15,938 | 0.919 / 1.443 / 1.805 | 1.803 | 190 | 54.5 | 93 / 0 | 1024 |
| `slow_failure` | 341 | 46.697 / 49.503 / 54.272 | 54.267 | 37 | 53.5 | 132 / 0 | 1024 |
| `reload` | 31,843 | 0.472 / 0.805 / 1.028 | 1.027 | 193 | 53.8 | 87 / 0 | 0 |
| `live_streams_websockets_short` | 57,213 | 0.272 / 0.417 / 0.570 | 0.569 | 194 | 57.0 | 72 / 2 | 0 |
| `primary_saturation` | 95 | 0.180 / 0.341 / 0.454 | 0.453 | 191 | 57.6 | 56 / 0 | 0 |
| `replay_saturation` | 45 | 0.633 / 1.034 / 1.359 | 1.356 | 176 | 58.5 | 73 / 0 | 128 |

RSS, task, and replay columns show the maximum across repeats; the other columns
show medians of run-level values. Throughput varies between independent runs on
a shared development machine. Header and body latency diverge for streaming:
headers arrive early while the three frames complete later. Mirrors stay capped
at four; capacity skips occur even against healthy mirrors when 16 primaries
compete for four optional slots. Discard deadlines dominate status/slow failover
latency. Ordinary scenarios return only HTTP 200; the admission cases also reject
overload, and their percentiles are dominated by those fast rejections.

### Matcher costs

Last-match scans across 1,000 routers, median batch-average microseconds:

| Matcher | µs |
| --- | ---: |
| Exact path | 3.43 |
| Prefix path | 11.96 |
| Template path | 32.07 |
| Regex path | 8.91 |
| Host suffix | 96.91 |
| Header equality | 27.79 |
| Query equality | 81.12 |
| Cookie equality | 54.55 |
| CIDR | 7.95 |

Path, header, cookie, and host matchers borrow normalized values instead of
allocating copies, and source-IP networks are parsed once when the graph is
compiled. At these costs the router needs no index or request cache, and
priority and declaration order stay as configured.

## Signer microbenchmark

The Criterion RSA-2048 user+organization benchmark (`crates/ctx`), quick sampling,
same hardware:

| Case | Median time | Tokens/s |
| --- | ---: | ---: |
| Single token | 1.484 ms | 674 |
| 2 workers, batch 32 | 24.606 ms | 1,300 |
| 4 workers, batch 64 | 25.281 ms | 2,532 |

These are Criterion's median estimates (`estimates.json`), not its fitted slope.
The 4-worker case uses Criterion's Rayon pool, not the gateway's two-worker
queue: it shows CPU scaling only. End-to-end capacity comes from the workload
results above.

## Backend round trips

Disposable local `redis:latest` and `postgres:17-alpine` containers (image IDs in
the raw results), exercising the actual `RedisStore`, GCRA/quota limiters, and
`DbStore` calls with the application's default pools. PostgreSQL runs migrations
before measurement; the organization query deliberately misses.

| Application call | p50, ms | p95, ms | p99, ms |
| --- | ---: | ---: | ---: |
| `redis_session_get_1k` | 0.321 | 0.391 | 0.436 |
| `redis_revocation_exists` | 0.300 | 0.356 | 0.501 |
| `redis_gcra` | 0.318 | 0.440 | 0.721 |
| `redis_quota` | 0.310 | 0.369 | 0.461 |
| `postgres_select1` | 0.670 | 0.864 | 1.348 |
| `postgres_org_lookup_miss` | 0.691 | 0.897 | 1.347 |

These round trips add latency outside the in-memory gateway CPU work. Docker's
local VM/network and the default pools matter; remote stores, contention,
failover, and full application authentication are separate integration concerns.
There is no cluster throughput claim here.

## Request paths with cluster backends

`benchmark_request_paths.py` runs `cluster_request_path_workload`
(`src/gate/tests/paths.rs`): it creates a real user, native session, cached API
key and first-party OAuth access token in its own migrated PostgreSQL database,
stores its session in Redis, serves the gateway on localhost, and measures one
request path at a time. The script starts disposable `redis:8.10-alpine` and
`postgres:17` containers on localhost from index digests pinned in the script, so
every host pulls its own native platform manifest, runs the workload with the
application's own store and database settings, and removes its containers; it
never reads `.env` or a deployment database.

Recorded 2026-11-17 from `8690dfa`, on the machine above (Apple M1 Pro, 10 CPUs,
16 GiB, macOS 27.2.1), Rust 1.99.1, release `cluster` build, with both backends
running natively (`sha256:71885d8cc6e4` and `sha256:3b0cda93be7c` index digests).
Sixteen closed-loop clients for five seconds, median of three runs. Responses are
`direct_response` 200 without a body, so upstream work is excluded; client,
gateway, PostgreSQL and Redis share the machine.

| Path | Successful requests/s | Body p50 / p95 / p99, ms | Redis round trips per request | Redis commands per request |
| --- | ---: | --- | ---: | ---: |
| `anonymous` | 10,446 | 1.48 / 2.05 / 2.77 | 2 | 8 |
| `api_key` | 7,548 | 2.06 / 2.73 / 3.58 | 3 | 9 |
| `session` | 5,988 | 2.61 / 3.35 / 4.28 | 4 | 10 |
| `oauth` | 2,719 | 5.73 / 7.18 / 9.19 | 6 | 12 |
| `rate_limit` | 10,009 | 1.50 / 2.18 / 3.13 | 2 | 8 |
| `quota` | 7,272 | 2.12 / 2.94 / 4.23 | 3 | 13 |

Round trips are counted client-side by the store command accounting behind
`stargate.store.redis.commands_per_request`. Server-side commands also include
what each Lua script issues internally, which is why one GCRA check costs four
commands (`EVALSHA`, `GET`, `SET`, `TIME`) but one round trip. The quota tracker
now keeps its window and counter as hash fields of one key, so its server-side
commands are `EVALSHA`, `TIME`, `HGET`, `HSET` and `EXPIRE`; the client still
issues one round trip.

The Redis CI job runs this workload in a short configuration with
`--check-round-trips`: a path above the current caps (1 anonymous, 2 rate limit
and quota, 3 API key, durable quota and session, 4 OAuth) fails the job. Only
the round-trip counts are gated; latency in CI is not.

The historical paths above compose: every request pays the ingress admission
check. A route with a `rate_limit` policy pays the subject rate check as well,
and so does an authenticated subject on a route without one; both are GCRA
scripts. Then:

- `anonymous` adds nothing: a route without a rate-limit policy charges no
  subject rate check to an anonymous request, so the recorded two round trips
  became one (the table above predates the change).
- `api_key` adds the cached subject `GET`. A cold key adds a PostgreSQL lookup
  and the cache `SET`; the warmup resolves it, so the row is the steady state.
- `session` adds the revocation `EXISTS` on the token `jti` and the subject
  `GET`.
- The recorded `oauth` baseline used the revocation `EXISTS`, the session
  directory `EXISTS` and `HGET`, and the subject `GET`, plus a PostgreSQL
  client lookup that was not a Redis round trip. Current sessions have no
  global directory; OAuth checks a session record and its current subject.
- `rate_limit` adds the subject rate check and selects a named bucket instead
  of the default one.
- `quota` adds the quota tracker script (`EVALSHA`, `GET`, `SET`, `INCRBY`,
  `TTL`, `TIME`) to the ingress check: its route selects a quota but no rate
  limit, so an anonymous request pays no subject rate check. It measures a
  short quota (one-hour window), whose counter lives in Redis. The recorded
  three round trips became two (the table above predates the change).
- `durable_quota` adds a calendar quota (one-day window) to the `api_key`
  path, because a long quota needs an authenticated subject. Its balance lives
  in PostgreSQL and is reserved in batches, so it adds no Redis round trip.
  CI enforces a cap of 3 Redis round trips. The current p99 target is 4.9 ms.

Current gateway authentication matches the router before verifying credentials.
Routes without policies use anonymous state even when credentials are present.
Native session and OAuth verification combine revocation and subject retrieval
in one script under the session hash tag; OAuth also reads the session record.
The gateway caches only OAuth client enabled/audience metadata for five seconds,
invalidated locally after admin changes. Identity, revocation and session state
are read afresh for every verification. The earlier tables retain their historical
results; the comparison below measures the current authentication changes.

`durable_quota` reference measurements were recorded 2026-11-23 from `837a78a`
with the same machine, images and workload (macOS 27.2.1, Rust 1.99.1, median
of three five-second runs with sixteen clients), next to the two paths it builds on:

| Path | Successful requests/s | Body p50 / p95 / p99, ms | Redis round trips per request | Redis commands per request |
| --- | ---: | --- | ---: | ---: |
| `api_key` | 7,719 | 2.02 / 2.61 / 3.31 | 3 | 9 |
| `quota` | 7,555 | 2.07 / 2.69 / 3.46 | 3 | 14 |
| `durable_quota` | 7,599 | 2.04 / 2.71 / 3.76 | 3 | 9 |

The durable quota issues the same Redis commands as `api_key`: its balance is
reserved in PostgreSQL in batches and spent in memory.

One application store read (`redis_get_1k`, a 1 KiB MessagePack subject) measured
inside the same workload: **0.288 / 0.393 / 0.600 ms** at p50/p95/p99. At that
round-trip cost the two admission checks alone explain most of the p50 gap from
the memory-store matrix (0.470 ms body p50 for `plain`): the Redis-backed gateway
is bounded by the number of store round trips a path needs, not by its own CPU
work. Round-trip and command counts were identical across the three runs; latency
and throughput vary between runs on a shared machine.

### Authentication comparison (2026-12-04)

A is `ebe1474dca83467ec0b026ffcdbf277a628b6a4d`; B is
`48450b14ca37dc0ca846ab66ee2bab1edcc198c2`. Both release `cluster` test
executables were built in separate target directories and frozen before the
measurement window. Their SHA-256 hashes are:

- A: `cbe076865dbca975f13c2bd3c578658065a709eb5f438723bb8729a1f91d0fb8`
- B: `c996ab6037d35d432e43ca9bf8afec5923805719e8147d2eba25bf6c549256a5`

The machine was the Apple M1 Pro above: 10 CPUs, 16 GiB, macOS 27.2.1,
Rust 1.99.1. The workload and native Redis/PostgreSQL index digests were the
same as the request-path fixture above: sixteen closed-loop clients, five
seconds per path, seven paths, empty `direct_response` 200 responses. The
frozen executables ran `gate::tests::paths::cluster_request_path_workload`
directly, without builds during measurement.

Three blocks of `(A/A, A/B/B/A)` produced eighteen executions: six A/B pairs
and three A/A pairs in the same window. Before every execution, Docker had no
running containers, Spotlight indexing was disabled, and the one-minute load
was below 4 (observed range 3.609863 to 3.996582). Each execution started only
its two disposable backend containers and removed them afterward. All
5,006,983 requests succeeded; no execution was replaced or mixed with an
earlier window.

The latency columns are medians of the six A or B observations used in the
comparison. Targets apply to B's median p99, not to an individual execution.

| Path | A body p99, ms | B body p99, ms | p99 target, ms | Redis round trips A → B |
| --- | ---: | ---: | ---: | ---: |
| `anonymous` | 2.485 | 2.548 | 3.6 | 2 → 2 |
| `api_key` | 3.279 | 3.240 | 4.7 | 3 → 3 |
| `session` | 3.966 | 3.319 | 5.6 | 4 → 3 |
| `oauth` | 6.944 | 3.513 | 12.0 | 5 → 4 |
| `rate_limit` | 2.339 | 2.404 | 4.1 | 2 → 2 |
| `quota` | 3.202 | 3.062 | 5.5 | 3 → 3 |
| `durable_quota` | 3.611 | 3.364 | 4.9 | 3 → 3 |

For each pair, the percentage difference is `100 × (B − A) / A`. The table
below reports the median of those six differences, which can differ from
the percentage change between the displayed latency medians. A/A noise is
the largest absolute percentage difference among the three control pairs
for that path and metric. Lower p99 and higher throughput are better.

| Path | Median p99 Δ, % | Max A/A p99 noise, % | Median successful requests/s Δ, % | Max A/A throughput noise, % |
| --- | ---: | ---: | ---: | ---: |
| `anonymous` | +1.04 | 5.76 | +0.42 | 1.03 |
| `api_key` | −3.32 | 9.48 | +0.57 | 0.87 |
| `session` | −13.97 | 15.29 | +24.18 | 2.36 |
| `oauth` | −49.28 | 3.44 | +103.45 | 3.18 |
| `rate_limit` | −0.57 | 15.13 | −1.11 | 2.36 |
| `quota` | −4.80 | 9.06 | +1.72 | 1.46 |
| `durable_quota` | −3.96 | 9.04 | +0.00 | 1.89 |

A path regresses if its median deterioration exceeds its maximum A/A noise,
or if B is worse in all six A/B pairs, for either metric. No path met either
condition, and every B median p99 was within its target.

Session p99 was lower in all six pairs, but its median improvement alone was
within the maximum A/A p99 noise; its throughput gain exceeded that metric's
noise. OAuth improved beyond its A/A noise in both metrics. Session and OAuth
each saved one Redis round trip. OAuth also avoided a client SQL read per
request through the bounded metadata cache. The older six-round-trip OAuth
row used a session directory that is absent from both revisions in this
comparison; the measured A cost was five. These results do not justify adding
an identity cache: revocation and logout remain visible at the next verification.

### Bearer classification comparison (2026-12-08)

A is `ef10c2f`; B is `f26639b`. A verified and decoded a bearer token once
when the claims classified as a native session, but twice when they classified
as a user-delegated OAuth access token: the session attempt failed and the OAuth
attempt repeated header parsing, signature verification and claims decoding. B
decodes and validates the token once, then classifies it from `azp` and `sid`.
Only the OAuth path can gain; the session path is the correctness and
regression control.

The release `edge` and `cluster` test executables were built in separate target
directories and frozen before the measurement window. Their SHA-256 hashes are:

- edge A: `ab9720dcd020356f7d08c726d738cec47d8f404e984c94bc97d4d132b4e3a994`
- edge B: `a9b55d460a416f38940febe6307ba7a797b4e09a6744134c1461746488c1a55d`
- cluster A: `411f553535e0dc6e7ad442e7b83657abad3d176d21410fe1b7f811efaca6f562`
- cluster B: `136b79fb2d073717a46b0eec6233c78159345345b05d3f10833723fbd7dcd3f2`

The machine was the Apple M1 Pro above: 10 CPUs, 16 GiB, macOS 27.2.1,
Rust 1.99.1. The workload was `edge_request_path_workload` or
`cluster_request_path_workload` with sixteen closed-loop clients, five seconds
per path and the `session` and `oauth` paths. Edge used an isolated data
directory; cluster used the same pinned native Redis and PostgreSQL images as
the request-path fixture above. Direct responses return 200 without a body, so
upstream work is excluded.

Three blocks of `(A/A, A/B/B/A)` per profile produced 36 executions: six A/B
pairs and three A/A pairs for each profile. All 7,499,243 requests succeeded;
no execution was replaced, every run started with Docker empty, Spotlight
indexing disabled and the one-minute load below 4 (observed range 2.737 to
3.996), and each execution removed its backend containers. The latency columns
are medians of the six A or B observations used in the comparison.

| Profile | Path | A p99, ms | B p99, ms | p99 target, ms | Redis round trips A → B |
| --- | --- | ---: | ---: | ---: | ---: |
| edge | `session` | 0.841 | 0.871 | - | 0 → 0 |
| edge | `oauth` | 0.925 | 0.888 | - | 0 → 0 |
| cluster | `session` | 3.916 | 3.938 | 5.6 | 3 → 3 |
| cluster | `oauth` | 4.223 | 4.123 | 12.0 | 4 → 4 |

For each pair the percentage difference is `100 × (B − A) / A`; the table
reports the median of the six differences, which can differ from the percentage
change between the displayed medians. A/A noise is the largest absolute
percentage difference among the three control pairs for that path and metric.
Lower p99 and higher throughput are better.

| Profile | Path | Median p99 Δ, % | Max A/A p99 noise, % | Median req/s Δ, % | Max A/A req/s noise, % |
| --- | --- | ---: | ---: | ---: | ---: |
| edge | `session` | +3.87 | 5.33 | −2.66 | 4.42 |
| edge | `oauth` | −4.50 | 2.10 | +7.47 | 8.29 |
| cluster | `session` | −1.57 | 5.30 | −0.33 | 2.60 |
| cluster | `oauth` | −1.95 | 4.85 | +1.03 | 1.49 |

A path regresses if its median deterioration exceeds its maximum A/A noise, or
if B is worse in all six A/B pairs, for either metric. No path met either
condition, and every B cluster p99 stayed within its target. The session control
stayed inside its A/A noise in both profiles. Edge OAuth p99 improved beyond
its p99 noise, and its throughput improved in all six pairs although the median
gain stayed inside the throughput noise; cluster OAuth medians stayed inside
their noise. Removing one decode moves a smaller fraction of the end-to-end
cost than of gateway CPU, and the cluster path already spends three or four
Redis round trips per request, so the measured gain is smaller than the
planning estimate from the CPU profiles. Round-trip counts did not change.

## CPU profiles of the request paths (2026-12-06)

The seven request paths were recorded separately on edge and cluster using
Instruments Time Profiler on an Apple M1 Pro (10 CPUs, 16 GiB), macOS 27.2.1,
Rust 1.99.1, aarch64. The captured source revision was `b717852`. Each process
ran 16 clients for 30 seconds after warmup, with HS256 tokens, OTLP disabled,
loopback HTTP/1, direct responses and the existing request-path fixtures.
Cluster used the pinned native Redis and PostgreSQL images listed above.
Every run started with a one-minute load below 4; every request succeeded and
the cluster command counts stayed within the existing per-path caps.

These are CPU profiles, with the benchmark driver and HTTP server in the same
process, including fixture setup and warmup. They include client I/O, kernel
calls and runtime work. They do not measure production listener middleware,
upstream dispatch, asymmetric JWT verification, or a full edge store. In the
edge capture the isolated fixture initializes memory settings without starting
the application background sweep worker. Latencies under instrumentation do
not establish latency budgets or a before/after improvement.

The release builds retained their normal optimization and allocator settings;
`CARGO_PROFILE_RELEASE_DEBUG=1` supplied symbols. Rust names were demangled and
remaining application addresses resolved offline against matching dSYMs.
Linker-folded symbols remain unattributed: their leaf samples account for
0.9–1.1% of cluster CPU and 1.8–2.1% of edge CPU. This is different from the
fraction of stacks that contain at least one folded caller. Flamegraph widths
count inclusive 1 ms CPU samples. Broad asynchronous ancestors include their
descendants and must not be added together. The flamegraphs are retained with
the measurement recordings outside the repository.

The table summarizes the full process profiles. JWT is the union of stacks in
`jsonwebtoken` decoding or `JwtConfig` verification; keys covers state-key
construction; headers covers `insert_limit_headers`. These scopes may overlap.
CPU seconds are summed samples across threads, rather than elapsed wall time.
The [machine-readable summary](gateway-profiles/2026-12-06/summary.json) also
records the starting loads, successful request counts and binary hashes.

| Profile | Path | CPU seconds | JWT % | Keys % | Limit headers % |
|:--|:--|--:|--:|--:|--:|
| edge | anonymous | 58.79 | 0.00 | 2.61 | 2.60 |
| edge | api_key | 58.90 | 0.00 | 3.99 | 2.45 |
| edge | session | 59.22 | 12.62 | 4.71 | 1.96 |
| edge | oauth | 59.43 | 21.11 | 4.92 | 1.76 |
| edge | rate_limit | 58.77 | 0.00 | 2.52 | 2.52 |
| edge | quota | 59.13 | 0.00 | 2.95 | 4.68 |
| edge | durable_quota | 58.92 | 0.00 | 4.45 | 4.32 |
| cluster | anonymous | 39.09 | 0.00 | 1.13 | 1.38 |
| cluster | api_key | 36.43 | 0.00 | 1.63 | 1.03 |
| cluster | session | 37.18 | 4.96 | 2.03 | 0.96 |
| cluster | oauth | 38.60 | 7.53 | 2.16 | 1.00 |
| cluster | rate_limit | 38.51 | 0.00 | 1.30 | 1.41 |
| cluster | quota | 36.02 | 0.00 | 1.26 | 2.12 |
| cluster | durable_quota | 36.39 | 0.00 | 2.06 | 1.90 |

The profiles suggest the following order for separate measured changes. The
estimates below are conditional CPU savings: halving a scope that owns `f` of
CPU saves `f/2`, with a CPU-bound throughput ceiling of `1/(1-f/2)`. They are
planning estimates, not measured gains, p99 predictions, or additive promises.

1. **Verify and decode bearer claims once before classifying native versus
   OAuth tokens.** `verify_bearer` currently attempts full session validation,
   then full OAuth validation; an OAuth token repeats header parsing, signature
   verification and claims decoding. The JWT scope owns 21.11% of edge OAuth
   CPU and 7.53% of cluster OAuth CPU. A 50% reduction in that scope would save
   about 10.55% and 3.77% of whole-process CPU, respectively (throughput ceilings
   +11.8% and +3.9%). The change must retain algorithm/key selection, signature,
   issuer, expiry, token-purpose, audience, session-owner and revocation checks
   on every request. The session path is a correctness and regression control.
2. **Reduce state-key construction and temporary string work.** Named key
   construction owns 2.52–4.92% of edge CPU and 1.13–2.16% of cluster CPU. Halving
   it would save roughly 1.3–2.5% and 0.6–1.1% of whole-process CPU. Allocation
   profiles should identify the concrete buffers before choosing a change;
   key schema, hash tags, network grouping and per-request state reads remain
   part of the contract.
3. **Reduce limit-response header construction.** The helper owns up to 4.68%
   of edge quota CPU and 2.12% of cluster quota CPU. A 50% reduction would save
   about 2.34% and 1.06% of whole-process CPU (throughput ceilings +2.4% and
   +1.1%). Preserve exact allowance, scope and Retry-After behavior, including
   failed-open requests that must expose no allowance headers.

Linear router matching is not a priority established by this capture: the
named routing scope owns at most 0.17% of edge and 0.08% of cluster CPU with
these seven small routes. It needs a router-count workload before any claim
about large configurations. The large `writev`/`recvfrom` shares include the
local benchmark client and Docker traffic, so they do not justify a server
transport change by themselves. Allocator frames alone likewise do not select
an allocator change.

To reproduce a native CPU capture, first compile the relevant release test
binary with symbols, prepare the same isolated database/store fixtures as the
request-path runner, and set `STARGATE_BENCH_SCENARIOS` to one path,
`STARGATE_BENCH_SECONDS=30` and `STARGATE_BENCH_WORKERS=16`. Then record the
frozen binary rather than invoking a build under the profiler:

```bash
xcrun xctrace record --template 'Time Profiler' --no-prompt \
  --output request-path.trace --time-limit 120s --launch -- \
  <test-binary> gate::tests::paths::edge_request_path_workload \
  --exact --ignored --nocapture --test-threads=1
xcrun xctrace export --input request-path.trace --output cpu.xml \
  --xpath '/trace-toc/run[@number="1"]/data/table[@schema="time-profile"]'
```

Use `cluster_request_path_workload` for cluster and its disposable backends.
The test process needs the same JWT, runtime-profile and isolated data/config
settings as the request-path runner. When launching through Instruments, pass
changed settings explicitly with `--env NAME=value`; omit empty assignments.
Decode frame/backtrace references in the exported XML, reverse leaf-to-root
stacks, and sum each row's sample weight before rendering the flamegraph.

## Allocation profiles of the request paths (2026-12-07)

All seven paths were captured separately on edge and cluster using Instruments
Allocations 27.2, with the same machine, native backend images, 16 clients and
HS256 fixtures as the CPU profiles. Each workload lasts five seconds. Source
revision `b3c9199` adds admin-query work and the full-store diagnostic to the
CPU-profile revision; the gateway verification path retains the same logic.
Every request succeeded, every run started with load below 4, and cluster
round-trip caps held. Optimization and allocator settings remained unchanged.
Copies of the diagnostic binaries were ad hoc signed with `get-task-allow`;
this allowed recording without changing machine-wide security settings.

The recorded trace keeps allocations that are later freed. For analysis,
Instruments' living-objects-only display filter was disabled on copies of the
capture bundles. Original recordings remain intact. Each flamegraph uses a
requested one-second interior selection, beginning three seconds before the
recording's end, to exclude fixture initialization and teardown. It weights
each exported heap allocation once. Anonymous VM mappings are excluded from
these graphs; their backing bytes must not be added to heap block sizes.
The [allocation data](gateway-profiles/2026-12-07/allocations.json) retain the
requested selection, emitted timestamp range, visible caller scopes, full
five-second-capture heap statistics, hashes and starting loads.

The capture includes the benchmark client and server. Native logging changes
scheduling and can introduce long pauses: the edge anonymous capture's
maximum request duration was 1.664 seconds, despite millisecond p99 under the
same instrumentation. Its interior selection emitted only 18,834 allocations.
These are call-site diagnostics; allocation-profile latency and throughput
must not be compared to the uninstrumented sweep runs. Counts below describe
the exported selections, not an allocation budget per production request.
Native stack-depth limits and inlining also constrain caller attribution.

| Profile | Path | Heap allocations in selection | Heap MiB in selection | JWT events | Key events | Limit-header events |
|:--|:--|--:|--:|--:|--:|--:|
| edge | anonymous | 18,834 | 9.6 | 0.00% | 8.67% | 11.79% |
| edge | api_key | 1,525,854 | 675.2 | 0.00% | 12.09% | 10.08% |
| edge | session | 1,289,039 | 499.1 | 14.48% | 14.47% | 8.35% |
| edge | oauth | 1,224,721 | 393.1 | 25.62% | 14.12% | 6.62% |
| edge | rate_limit | 1,250,488 | 619.6 | 0.00% | 8.41% | 11.47% |
| edge | quota | 1,465,484 | 582.6 | 0.00% | 9.10% | 18.20% |
| edge | durable_quota | 1,413,431 | 521.7 | 0.00% | 12.45% | 16.60% |
| cluster | anonymous | 891,308 | 471.4 | 0.00% | 7.22% | 9.84% |
| cluster | api_key | 943,200 | 434.7 | 0.00% | 9.72% | 8.11% |
| cluster | session | 1,024,423 | 422.7 | 12.00% | 11.98% | 6.91% |
| cluster | oauth | 1,061,985 | 372.3 | 21.19% | 11.68% | 5.47% |
| cluster | rate_limit | 1,029,546 | 531.6 | 0.00% | 7.03% | 9.59% |
| cluster | quota | 1,000,946 | 422.6 | 0.00% | 7.55% | 15.11% |
| cluster | durable_quota | 1,039,144 | 409.6 | 0.00% | 10.48% | 13.98% |

JWT, keys and headers use the same visible caller-scope definitions as the CPU
table. The event shares support the proposed focus on duplicate bearer
verification, repeated key construction and limit-header construction. A
reduction in event count is distinct from a reduction in allocated bytes or
CPU time; the CPU-based conditional estimates above remain the gain model.
Large HTTP-buffer allocations include client work and need an external driver
before they can justify a server transport optimization. Retained bytes from
these short captures do not establish the absence of a long-lived leak.

To reproduce the analysis, retain freed allocation events in the Allocations
template, select all created objects rather than only living objects, and
export the Allocations List with backtraces. This requires an Instruments
version that exports those backtraces (see the
[Xcode 27 release notes](https://developer.apple.com/documentation/xcode-release-notes/xcode-27-release-notes)).
The analysis copies here change only the saved living-objects-only display
setting; they add no recording events. For an interior selection beginning at three seconds:

```bash
xcrun xctrace export --input analysis-copy.trace --output allocations.xml \
  --xpath '/trace-toc/run[@number="1"]/tracks/track[@name="Allocations"]/details/detail[@name="Allocations List"]' \
  --time-start 3s --duration 1s
xcrun xctrace export --input original.trace --output heap-totals.xml \
  --xpath '/trace-toc/run[@number="1"]/tracks/track[@name="Allocations"]/details/detail[@name="Statistics"]'
```

Resolve frame references, demangle Rust symbols, reverse each leaf-to-root
backtrace and aggregate one count per exported heap allocation. Keep rounded
block-size weights separate from count weights and preserve full-capture
statistics separately from the interior selection. Raw traces and XML remain
private because their environment metadata includes synthetic credentials and
local paths; the published summaries contain aggregate counters and provenance.

## Full edge store and periodic sweep (2026-12-07)

The existing one-second sweep was measured against the same frozen edge test
binary with that sweep disabled. A is the diagnostic control without sweeping;
B runs `MemoryStore::sweep` once per second through `spawn_blocking`, as the
application worker does. Each process fills the configured 256 MiB budget until
`StoreError::Full`, then frees and recounts only 64 KiB for traffic-key recreation.
Half the filler entries are 64-byte strings, a quarter are 1024-byte strings,
and a quarter are hashes with four 32-byte fields. Filler entries have no TTL;
this isolates a full scan of retained state rather than expiration churn.

Each process warms all seven paths, then runs each for five seconds with 16
clients. Six A/B pairs follow ABBA order; three A/A pairs in the same quiet
window measure noise. All 18 processes started with one-minute load below 4,
and every request succeeded. The binary source revision was `b3c9199`, with
normal release optimization/allocator settings and debug symbols. Both modes
use the identical binary; only the diagnostic sweep toggle differs.

The median of the completed sweeps is **48.39 ms**, maximum **81.37 ms**. At a
one-second cadence the median wall duration occupies 4.84% of the interval.
It holds shard write locks in succession rather than locking the entire map
for that duration. A separate native thread probes read-lock acquisition on
256 filler keys across the map, once per millisecond. Its timing includes
lookup, hashing and scheduler delays, so it bounds the observed read-lock wait rather than
isolating time inside the lock implementation. Its distribution is distinct
from the gateway requests' key distribution and transaction-mutex wait.

For sweep-overlapping probes, the median per-run p99 ranges from **0.011 to
0.399 ms** across paths. The largest observed probe was **2.053 ms**. For
requests whose measured lifetime overlaps a sweep, median per-run p99 is
**0.998–1.337 ms**, compared with **0.586–0.831 ms** for the complete B runs.
An overlap subset naturally selects some longer requests; these figures
characterize the subset and do not alone establish causation.

| Path | B p99 ms | Overlap p99 ms | Paired p99 delta | A/A p99 noise max | Paired throughput delta | A/A throughput noise max | p99 regression rule |
|:--|--:|--:|--:|--:|--:|--:|:--|
| anonymous | 0.586 | 0.998 | +1.18% | 9.15% | +3.42% | 2.74% | not detected |
| api_key | 0.650 | 1.030 | +2.34% | 4.70% | +1.53% | 0.83% | not detected |
| session | 0.737 | 1.191 | +5.75% | 14.87% | -1.78% | 5.30% | yes (6/6 worse) |
| oauth | 0.797 | 1.337 | -0.13% | 8.52% | -0.32% | 3.61% | not detected |
| rate_limit | 0.590 | 0.998 | +3.51% | 9.87% | +2.10% | 3.65% | not detected |
| quota | 0.643 | 1.074 | +1.36% | 13.75% | +0.73% | 5.75% | not detected |
| durable_quota | 0.831 | 1.148 | +5.80% | 5.82% | -0.66% | 2.29% | not detected |

Paired deltas are medians of `(B/A - 1) × 100`, and noise is the largest absolute
A/A delta for that path. The rule flags a regression when the median worsening
exceeds A/A noise, or every one of the six A/B pairs worsens. **Session p99
worsens in all six pairs**, despite its median delta falling inside the A/A
noise envelope. Other paths meet neither p99 rule; this does not establish
zero impact. No path meets the throughput-regression rule. These results
measure the cost of the existing sweep in this workload; they are not an
absolute deployment latency guarantee.

The actual `/admin/health` handler reports about **255.94 MiB** after headroom
is reserved. RSS immediately after filling is **404.38–418.84 MiB**: median
RSS/estimate **1.596**, range **1.580–1.637**. Subtracting RSS measured after
warmup but before filling gives a median incremental-RSS/estimate ratio of
**1.496**, range **1.479–1.536**. Whole-process RSS includes the benchmark client,
server, SQL pool, code and allocator state. Neither ratio estimates allocator
fragmentation alone, and neither is a universal multiplier. A 256 MiB store
budget is not a 256 MiB process-memory cap.

The [complete pair data and starting loads](gateway-profiles/2026-12-07/sweep.json)
include all six A/B and three A/A pairs per path, throughput, overlap/probe
statistics, RSS and individual sweep durations. No runtime optimization was
made from this result. The next store experiment should bound work under each
shard lock and avoid remeasuring every retained value each second, while
preserving expiration, capacity and transaction guarantees. Its initial target
is to remove the observed session-tail cost; the present data cannot predict
a gain for a specific implementation.

The full-store diagnostic is opt-in. Run the frozen
`gate::tests::paths::edge_request_path_workload` test with
`STARGATE_BENCH_FULL_STORE=1`, `STARGATE_BENCH_MANUAL_SWEEP=1`, and
`STARGATE_BENCH_SWEEP=off` or `on`, retaining the same isolated JWT/data settings
as the request-path workload. Set `STARGATE_BENCH_SECONDS=5` and
`STARGATE_BENCH_WORKERS=16`. Alternate the toggles in the order above without
rebuilding between runs. Its JSON retains raw probe/sweep intervals for audit.

## Bounded edge store sweep (2026-12-10)

The final candidate `708b241` was compared with the unmodified base `f0d1a8a`
(A, `main`). A scans the map and holds each shard's write lock while removing
expired entries and recomputing every retained value's size. B maintains the
estimate on writes and records deadlines in a sharded, ordered index. Nearby
millisecond deadlines share a second-wide bucket, reducing the number of
allocated sets. The sweep takes due buckets in bounded batches per index lock,
then rechecks each real deadline under the entry lock before removal.

Rounding makes a bucket due at the first whole second at or after the exact
deadline. It adds at most 999 ms before sweep eligibility, followed by the
server's one-second tick and scheduling, contention and due-batch processing.
Reads still enforce the exact millisecond deadline. Restore rebuilds the index
including empty hashes, which its final sweep removes. Transactions settle the
estimate from the bytes their writes actually add and remove; concurrent
expiration removals cannot credit the same bytes twice.

Eighteen runs completed in one quiet window: six A/B pairs in ABBA order and
three A/A noise pairs, seven paths, sixteen clients, five seconds per path,
256 MiB store budget. All processes started with load1 between 3.06 and 3.92,
no containers were active, and every request succeeded. The runner waited for
load1 below 4 between processes when needed. Both binaries are release builds
with debug symbols from separate target directories.

Both fixtures have the same value mix: 50% 64-byte strings, 25% 1024-byte
strings and 25% four-field hashes with 32-byte strings. The unmodified base's
filler has no expiry. Every B filler has a twelve-hour deadline, except one in
128 hashes with fields staggered from ten to forty-nine seconds after filling,
as in the preceding A/B series. Each fills the budget until `StoreError::Full`
and frees only 64 KiB for traffic-key recreation. This comparison includes
both the new index and its write-side work with TTL-bearing filler; it is not
a same-binary sweep-on/off comparison of the final candidate.

| Sweep | Completed | Median | p99 | Max |
|:--|--:|--:|--:|--:|
| A, main | 432 | 50.31 ms | 55.88 ms | 82.37 ms |
| B, final candidate | 216 | 0.44 ms | 0.73 ms | 0.91 ms |

A runs twelve times including noise controls, B six; each process sweeps once
per second during its 36-second workload. The median duration falls from
50.31 to 0.44 ms, about 115-fold.

| Path | A p99 ms | B p99 ms | Paired p99 delta | A/A p99 noise max | Paired throughput delta | A/A throughput noise max | Regression rule |
|:--|--:|--:|--:|--:|--:|--:|:--|
| anonymous | 0.6373 | 0.6186 | -2.79% | 3.65% | +2.62% | 2.19% | not detected |
| api_key | 0.7618 | 0.7208 | -6.10% | 5.66% | +2.28% | 2.32% | not detected |
| session | 0.8614 | 0.8025 | -6.63% | 6.26% | +3.84% | 3.57% | not detected |
| oauth | 0.9009 | 0.8235 | -8.23% | 5.60% | +4.07% | 1.45% | not detected |
| rate_limit | 0.7085 | 0.6679 | -5.25% | 3.49% | +3.47% | 3.04% | not detected |
| quota | 0.7108 | 0.6706 | -5.29% | 3.51% | +3.27% | 2.98% | not detected |
| durable_quota | 1.0389 | 1.0255 | -2.51% | 3.80% | +2.61% | 1.72% | not detected |

Paired deltas are medians of per-pair percentage changes, B relative to A;
noise is the largest absolute A/A delta for that path. A regression means
median worsening beyond that noise or worsening in all six A/B pairs. No path
meets either the p99 or throughput rule. The p99 decrease exceeds A/A noise on
`api_key`, `session`, `oauth`, `rate_limit` and `quota`; `anonymous` and
`durable_quota` remain inside their noise. These are measurements of this
fixture and machine, not deployment latency guarantees.

### Memory outside the admission estimate

The expiration index remains outside `STORE_MAX_MEMORY_MB`. Its cost depends
on how many deadlines share a second in the same shard, not merely on whether
each deadline is distinct. The deterministic allocation count below extends
the heap fixture without changing the store code or repeating the latency
window.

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

All three repeats gave identical counts in each case. The one-millisecond
case spans 199,999 ms; the other cases space the same keys 10, 100 or 1,000 ms
apart, leaving the admission estimate unchanged. The dense case adds less
than 100 B/key; that threshold does not hold for sparse deadlines.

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

In the mixed full-store workload, median whole-process RSS after filling
rises from **410.39 MiB** (A) to **507.09 MiB** (B), about
**96.70 MiB** more at the same **255.94 MiB** admission estimate.
Median RSS/estimate is **1.603** for A and **1.981** for B (ranges 1.584–1.646
and 1.966–2.025). This includes the benchmark client and server, SQL pool, code
and allocator state. The ratio is not a universal multiplier; leave room for
the index and other process memory above the configured store budget. See
[edge store memory](sizing.md#edge-store-memory).

The [final pair data, loads, sweep durations, RSS and heap counts](gateway-profiles/2026-12-10/sweep.json)
record the full candidate revision and binary hashes.

### Previous sweep-on/off control (2026-12-09)

The previous candidate **`99a229e`**, with millisecond rather than second-wide
index buckets, also ran a same-binary comparison: B with the sweep enabled,
C with `STARGATE_BENCH_SWEEP=off`. Six B/C pairs in BCCB order and three C/C
noise pairs showed no p99 or throughput regression. This is historical
evidence for that previous candidate; it does not isolate the final
candidate's sweep cost.

| Previous sweep | Completed | Median | p99 | Max |
|:--|--:|--:|--:|--:|
| B in the B/C series, `99a229e` | 216 | 0.46 ms | 0.71 ms | 1.52 ms |
| C, same binary with sweep off | 0 | — | — | — |

| Path | Paired p99 delta, B vs C | C/C p99 noise max | Regression rule |
|:--|--:|--:|:--|
| anonymous | -0.90% | 1.42% | not detected |
| api_key | -1.26% | 3.26% | not detected |
| session | -0.87% | 2.74% | not detected |
| oauth | -4.53% | 0.81% | not detected |
| rate_limit | -2.75% | 6.90% | not detected |
| quota | -3.11% | 2.07% | not detected |
| durable_quota | -0.22% | 0.91% | not detected |

The [previous comparison data](gateway-profiles/2026-12-09/sweep.json) retain
that candidate's A/B and B/C series. The final candidate's A/B results above
replace the earlier A/B report.

## Release profile and allocator short workloads (2026-12-07)

These are short-load results; the build-cost comparisons and final allocator
selection follow below. The experiment uses source `643a11f`,
Rust 1.99.1 and native Linux arm64 executables on the Apple M1 Pro above. Docker
Desktop supplies ten vCPUs and 8,214,786,048 bytes to its Linux VM. Client and
gateway share the test process and its allocator, so these changes describe the
whole workload process. They do not isolate production server CPU or memory.

The runtime is Debian bookworm with glibc `2.36-9+deb12u14`; it is frozen
separately from the compiler image. Backends use the request-path runner's
pinned native Redis and PostgreSQL images, on a private Docker bridge. This
Linux transport and libc differ from the historical macOS request-path table;
compare candidates with their paired Linux controls, rather than subtracting
those historical values. The absolute p99 ceilings remain listed in the JSON.

A is the previous release profile (local ThinLTO only, sixteen codegen units)
and B enables cross-crate `lto = "thin"` with `codegen-units = 1`, retaining
unwinding. Cargo documents the distinction between local and cross-crate
optimization in its [LTO profile reference](https://doc.rust-lang.org/cargo/reference/profiles.html#lto).
Allocator comparisons then use the optimized glibc build as A and mimalloc,
jemalloc or mimalloc secure as B. Targets and frozen binaries are
separate for every variant. Each comparison has six A/B pairs, in three ABBA
blocks; the previous and optimized glibc controls each have three A/A pairs in
the same quiet session. All sixty runs completed: 45,970,140 successful requests,
zero failures, and starting one-minute loads from 3.382 to 3.998. The runner
waited between runs whenever load reached four; no wait reached five minutes.
Every path retained its Redis round-trip cap.

Each run uses the baseline's seven paths, five seconds per path and sixteen
closed-loop clients on a two-worker Tokio runtime. Responses are empty local
200s. Credentials have a three-hour lifetime; that changes no authentication
checks. Only Rust allocations use the selected
global allocator; native libraries keep their existing allocation paths.

The candidates are `mimalloc 0.1.52` / `libmimalloc-sys 0.1.49` (native 3.3.2,
`MI_SECURE=4` for the secure build), and `tikv-jemallocator 0.8.0` /
`tikv-jemalloc-sys 0.8.0` (native 5.4.0-1, commit `27ab18cd`). The
[jemalloc upstream](https://github.com/jemalloc/jemalloc) and
[TiKV wrapper](https://github.com/tikv/jemallocator) were active when checked on
7 December; neither repository was archived. Use the locked versions and native
revision above when interpreting the numbers.

[The JSON summary](gateway-profiles/2026-12-07/release-allocators-short.json)
contains each run's load, binary hashes, counts and percentiles, the six paired
changes, three-pair noise bounds and absolute candidate medians. Raw logs remain
with the experiment recordings.

In each table, absolute figures are medians of the six paired A or B runs.
Changes are medians of the six percentage differences, rather than percentages
computed from the two absolute medians. A/A bounds are maximum absolute paired
changes. Negative latency and positive throughput changes improve the result.
A regression means median worsening exceeds that bound, or every A/B pair
worsens; the same rule is checked for p50 as well as p99 and throughput.

### Thin LTO and one codegen unit

| Path | A req/s; p50 / p99 ms | B req/s; p50 / p99 ms | p99 change | req/s change | A/A p99 / req/s bound |
|:--|--:|--:|--:|--:|--:|
| `anonymous` | 32,130; 0.477 / 0.877 | 33,229; 0.464 / 0.829 | -2.07% | +1.88% | 3.25% / 2.07% |
| `api_key` | 19,926; 0.777 / 1.322 | 21,005; 0.739 / 1.253 | -4.19% | +5.25% | 2.06% / 0.50% |
| `session` | 17,465; 0.893 / 1.444 | 18,164; 0.856 / 1.416 | -3.77% | +4.68% | 1.76% / 0.92% |
| `oauth` | 14,573; 1.073 / 1.701 | 15,407; 1.016 / 1.608 | -5.79% | +5.41% | 4.88% / 1.45% |
| `rate_limit` | 22,836; 0.678 / 1.175 | 23,776; 0.654 / 1.113 | -4.05% | +3.89% | 3.07% / 1.27% |
| `quota` | 22,792; 0.680 / 1.171 | 23,664; 0.657 / 1.118 | -3.81% | +3.43% | 5.15% / 1.25% |
| `durable_quota` | 18,412; 0.832 / 1.705 | 19,450; 0.795 / 1.432 | -11.49% | +4.71% | 7.21% / 2.75% |

### mimalloc

| Path | A req/s; p50 / p99 ms | B req/s; p50 / p99 ms | p99 change | req/s change | A/A p99 / req/s bound |
|:--|--:|--:|--:|--:|--:|
| `anonymous` | 33,290; 0.463 / 0.825 | 33,263; 0.464 / 0.829 | +0.58% | -0.36% | 4.73% / 1.56% |
| `api_key` | 20,865; 0.743 / 1.265 | 21,544; 0.717 / 1.222 | -1.29% | +2.70% | 7.99% / 2.51% |
| `session` | 18,173; 0.855 / 1.410 | 18,736; 0.829 / 1.373 | -3.37% | +3.08% | 5.29% / 1.56% |
| `oauth` | 15,248; 1.020 / 1.649 | 15,809; 0.981 / 1.572 | -5.08% | +4.30% | 4.74% / 1.73% |
| `rate_limit` | 23,518; 0.657 / 1.133 | 24,374; 0.637 / 1.085 | -3.82% | +3.11% | 4.11% / 0.32% |
| `quota` | 23,388; 0.662 / 1.144 | 24,296; 0.639 / 1.090 | -4.32% | +3.55% | 4.37% / 1.25% |
| `durable_quota` | 19,286; 0.799 / 1.470 | 20,262; 0.752 / 1.387 | -5.01% | +5.24% | 6.59% / 2.27% |

### jemalloc

| Path | A req/s; p50 / p99 ms | B req/s; p50 / p99 ms | p99 change | req/s change | A/A p99 / req/s bound |
|:--|--:|--:|--:|--:|--:|
| `anonymous` | 33,057; 0.466 / 0.843 | 34,328; 0.451 / 0.779 | -8.05% | +4.46% | 4.73% / 1.56% |
| `api_key` | 20,849; 0.743 / 1.270 | 21,986; 0.705 / 1.166 | -9.45% | +5.39% | 7.99% / 2.51% |
| `session` | 18,086; 0.857 / 1.446 | 19,052; 0.823 / 1.297 | -9.10% | +4.62% | 5.29% / 1.56% |
| `oauth` | 15,429; 1.013 / 1.610 | 15,940; 0.981 / 1.516 | -6.71% | +3.81% | 4.74% / 1.73% |
| `rate_limit` | 23,724; 0.655 / 1.113 | 24,692; 0.631 / 1.043 | -6.45% | +4.17% | 4.11% / 0.32% |
| `quota` | 23,689; 0.656 / 1.118 | 24,665; 0.633 / 1.047 | -6.35% | +4.16% | 4.37% / 1.25% |
| `durable_quota` | 19,319; 0.798 / 1.469 | 20,912; 0.739 / 1.323 | -9.81% | +8.71% | 6.59% / 2.27% |

### mimalloc secure

| Path | A req/s; p50 / p99 ms | B req/s; p50 / p99 ms | p99 change | req/s change | A/A p99 / req/s bound |
|:--|--:|--:|--:|--:|--:|
| `anonymous` | 33,173; 0.464 / 0.839 | 31,687; 0.486 / 0.865 | +2.23% | -3.98% | 4.73% / 1.56% |
| `api_key` | 21,007; 0.738 / 1.273 | 20,092; 0.770 / 1.307 | +0.75% | -3.42% | 7.99% / 2.51% |
| `session` | 18,319; 0.849 / 1.410 | 17,426; 0.892 / 1.471 | +4.69% | -4.90% | 5.29% / 1.56% |
| `oauth` | 15,337; 1.017 / 1.647 | 14,742; 1.055 / 1.694 | +4.04% | -4.05% | 4.74% / 1.73% |
| `rate_limit` | 23,764; 0.653 / 1.126 | 22,650; 0.685 / 1.176 | +4.35% | -4.60% | 4.11% / 0.32% |
| `quota` | 23,846; 0.652 / 1.111 | 22,665; 0.685 / 1.180 | +5.21% | -5.24% | 4.37% / 1.25% |
| `durable_quota` | 19,371; 0.796 / 1.449 | 19,037; 0.804 / 1.522 | +3.68% | -1.62% | 6.59% / 2.27% |

Thin LTO produces no relative regression in these paths. API-key and OAuth
throughput improve by 5.25% and 5.41%; durable-quota p99 improves by 11.49%.
The allocator comparisons also find no relative regression for ordinary
mimalloc or jemalloc. Ordinary mimalloc crosses the five-percent gate on OAuth
p99 (-5.08%) and durable-quota throughput (+5.24%). Jemalloc p99 improves by
6.35–9.81% across all seven paths, beyond the corresponding A/A bounds; its
throughput changes are +3.81–8.71%.

Mimalloc secure crosses no five-percent improvement gate and lowers throughput
in every path. All seven paths meet a throughput regression rule, including the
all-six-pairs rule where applicable. Its candidate p99 medians still satisfy
the numerical absolute ceilings; that does not remove the relative regressions.
The short runs alone do not select an allocator. The following comparisons
include cold compilation costs and final image sizes; the final selection
explains why sustained RSS was not measured. These are measurements of the
pinned Linux test workload, rather than a performance guarantee for another
architecture or deployment.

## Release profile build and image costs (2026-12-10)

This compares the same `643a11f` source and glibc variants as the short
workloads above: A retains local ThinLTO and sixteen codegen units; B uses
cross-crate thin LTO and one codegen unit. Both retain unwinding. Rust 1.99.1
and the Debian bookworm runtime are frozen by image ID, with identical
application assets and common runtime layers. The builds run natively on
Linux arm64 in the same Docker Desktop VM. No native amd64 measurement is
available.

Each observation starts with an empty, separate Cargo target and uses four
build jobs, a warm registry, `--offline --locked`, and no container network.
It builds only the cluster server executable and its dependencies, without
the test executable. Build time includes Docker launch and Cargo compilation;
runtime image assembly is timed separately. Asset preparation is excluded.
Docker build cache remains available for the frozen common layers. Image
size is Docker's logical uncompressed size, including those common layers;
it is neither compressed transfer size nor unique disk usage.

All eighteen observations completed: six A/B pairs in three ABBA blocks,
then three A/A pairs in the same quiet window. Starting one-minute loads
range from 3.064 to 3.977; the runner waited whenever load reached four,
and no wait reached five minutes. One earlier attempt compiled successfully
but failed image-tag validation; it was excluded, and the complete sequence
restarted with fresh targets. Every completed executable has the same SHA-256
as its previously frozen variant, including across all twelve A builds.

| Metric | A median | B median | Paired change | A/A bound |
|:--|--:|--:|--:|--:|
| Server build | 196.215 s | 275.586 s | +40.21% | 1.62% |
| Runtime image assembly | 0.987 s | 0.841 s | -14.58% | 5.85% |
| Server ELF | 46.344 MiB | 35.147 MiB | -24.16% | 0.00% |
| Uncompressed runtime image | 150.969 MiB | 139.773 MiB | -7.42% | 0.00% |

Absolute medians use the six paired observations per arm; changes are medians
of the six individual percentage differences. A/A bounds are maximum absolute
paired changes. Lower values improve all four cost metrics. The
[complete summary](gateway-profiles/2026-12-10/release-profile-costs.json)
records every observation, starting load, executable hash, pair assignment
and noise delta. Raw compilation and image-builder logs remain with the
experiment recordings.

Thin LTO increases build time in all six pairs and beyond the A/A noise
bound. Its short-load gains therefore carry a measured compilation cost;
there is no claim of an improvement in every metric. The executable shrinks
by 11,740,248 bytes, and the image shrinks by the same amount because its
other layers are fixed. Image assembly is faster in all six pairs, but both
medians are below one second and exclude asset preparation and network pulls.
These observations compare release profiles with glibc only. The following
sections compare allocator build costs and image sizes separately.

## Mimalloc build and image costs (2026-12-10)

A is glibc and B is ordinary mimalloc, using the same pinned source, compiler,
runtime and native Linux arm64 setup as above. Both arms enable thin LTO and
one codegen unit, with unwinding retained. B adds `allocator-mimalloc` to the
cluster build; its locked versions remain `mimalloc 0.1.52` and
`libmimalloc-sys 0.1.49`, with native mimalloc 3.3.2 and secure mode disabled.
Only the Rust global allocator changes; native libraries keep their existing
allocation paths.

All eighteen observations completed in a separate quiet window: six A/B
pairs in three ABBA blocks, then three A/A pairs using glibc. Starting
one-minute loads range from 3.184 to 3.979. Initial load was above four, so
the runner waited before starting; no preflight wait reached five minutes.
Every observation again uses an empty separate Cargo target, four jobs, a
warm registry, offline locked dependencies and no container network. Runtime
image assets and common layers remain frozen. Build and image assembly have
the separate timing scopes described above; image sizes are uncompressed
logical sizes.

| Metric | A median | B median | Paired change | A/A bound |
|:--|--:|--:|--:|--:|
| Server build | 271.513 s | 270.651 s | +0.74% | 0.94% |
| Runtime image assembly | 0.904 s | 0.874 s | -3.41% | 25.42% |
| Server ELF | 35.147 MiB | 35.447 MiB | +0.85% | 0.00% |
| Uncompressed runtime image | 139.773 MiB | 140.072 MiB | +0.21% | 0.00% |

Absolute medians and median paired changes are distinct statistics: the
slightly lower absolute B build median does not mean its paired change is
negative. Build time has mixed pair directions and its median increase stays
inside the A/A bound. Subsecond image-assembly changes also stay inside their
noise bound, with mixed pair directions; these runs establish no assembly
speed improvement.

Mimalloc adds 313,808 bytes to both the executable and the runtime image.
Both size metrics worsen in all six pairs against a zero A/A bound. These
are measured cost regressions under the same regression rule, so ordinary
mimalloc does not satisfy the allocator selection condition requiring no
regression in the other measurements. Its previously recorded request-path
gains do not remove these costs. The next comparison covers jemalloc, and
the final selection uses the combined short-load and cost evidence.

[The complete summary](gateway-profiles/2026-12-10/mimalloc-costs.json)
contains every observation, starting load, executable hash, pair assignment
and noise delta. All glibc executables match their frozen artifact hash.
The native mimalloc startup banner embeds compilation date and time, and
candidate hashes differ across fresh builds. Fixed source and build inputs,
plus identical candidate sizes, are verified; byte-for-byte candidate
reproducibility is not claimed. Raw logs remain with the experiment recordings.

## Jemalloc build and image costs (2026-12-11)

A is glibc and B is jemalloc, with thin LTO, one codegen unit and unwinding
in both arms. The source remains `643a11f`, compiled by the frozen Rust
1.99.1 image for native Linux arm64. B adds `allocator-jemalloc` to the
cluster build, using the locked `tikv-jemallocator 0.8.0` and
`tikv-jemalloc-sys 0.8.0`, native 5.4.0-1 at commit `27ab18cd`. Runtime,
application assets and common image layers remain frozen and identical.
Only the Rust global allocator changes.

All eighteen observations completed: six A/B pairs in three ABBA blocks,
then three A/A pairs using glibc in the same quiet window. Starting
one-minute loads range from 3.399 to 3.950. The runner waited about two
minutes for initial load to fall below four; later gaps between completed
observations and the next start, including cleanup, were below 41 seconds.
No preflight wait reached five minutes. Every build again uses a fresh,
separate Cargo target, four jobs, a warm registry, offline locked
dependencies and no container network. Build and image assembly use the
same separate timing scopes as the preceding cost comparisons.

| Metric | A median | B median | Paired change | A/A bound |
|:--|--:|--:|--:|--:|
| Server build | 274.054 s | 292.306 s | +7.22% | 1.55% |
| Runtime image assembly | 0.973 s | 0.874 s | -7.46% | 10.71% |
| Server ELF | 35.147 MiB | 35.720 MiB | +1.63% | 0.00% |
| Uncompressed runtime image | 139.773 MiB | 140.346 MiB | +0.41% | 0.00% |

Absolute figures are medians of the six paired observations per arm; changes
are medians of the individual percentage differences. A/A bounds are maximum
absolute paired changes. Jemalloc takes longer to compile in every A/B pair,
with median worsening beyond the noise bound. Its executable and runtime
image each grow by 600,928 bytes, in every pair against zero size noise.
Both image-assembly medians remain below a second; the median decrease is
smaller than the A/A bound. The image figures are logical uncompressed sizes,
including the common layers, rather than compressed transfer sizes.

[The complete summary](gateway-profiles/2026-12-11/jemalloc-costs.json)
records every observation, starting load, executable hash, pair assignment
and noise delta. All eighteen executables match their corresponding frozen
artifact SHA-256, with constant sizes within each arm. Compiler-artifact
features and release optimization were checked for every observation.
Raw compilation and image-builder logs remain with the experiment recordings.

Jemalloc fails the condition requiring no regression in other measurements
on both compilation time and size. Ordinary mimalloc also fails that
condition on size, as recorded above. Their short request-path gains do not
remove these measured costs. These regressions determine the final selection
below; sustained RSS and load-decline measurements were not performed.

## Release configuration and allocator selection (2026-12-11)

The release profile uses `lto = "thin"` and `codegen-units = 1`, with the
default unwinding behavior retained. This deliberately accepts the measured
40.21% cold-build increase for the request-path gains and smaller executable
and image. API-key and OAuth throughput improve by 5.25% and 5.41%, and
durable-quota p99 improves by 11.49%, without a relative regression in the
short workloads. Request panics continue to unwind.

The allocator selection rule requires at least a 5% p99 or throughput gain,
or a 15% RSS reduction after an hour, with no regression in other measured
metrics beyond the A/A noise bound or in all six A/B pairs. Allocator cost
comparisons hold the optimized release profile constant in both arms.
Ordinary mimalloc meets a short-load gain threshold but increases executable
and image sizes in all six cost pairs against zero size noise. Jemalloc
improves short-load p99 but increases cold-build time beyond its noise bound
and increases both sizes in every pair. Mimalloc secure fails the short-load
gain threshold and regresses in throughput across all seven paths.

The system allocator is retained: release images based on Debian bookworm
continue to use glibc. The experimental allocator features and dependencies
are removed from the final build. Their recorded source revision and results
above document the comparison.

RSS under sustained load, after one hour and after load decline was not
measured. Both ordinary candidates already violate the condition requiring
no other measured regressions, so even a qualifying RSS improvement could
not change the selection; the sustained RSS experiment was omitted. No
one-hour memory-use or post-load reclamation benefit is claimed. The unused
sustained-RSS benchmark extension was removed as well.

These allocator measurements are native Linux arm64 only. No native amd64
measurements were available, and no emulated results are presented. The
historical macOS workload figures elsewhere in this document remain separate
context, rather than evidence for the Linux allocator comparison.

## Sustained bounded work

Fifteen seconds per case, one continuous process:

| Case | Successful requests/s | Gateway task peak | Total Tokio task peak | Replay peak, KiB | RSS peak, MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Slow mirror | 17,927 | 4 | 132 | 256 | 49.8 |
| Status failover | 698 | 0 | 154 | 1,024 | 58.2 |
| Transport failover | 13,443 | 0 | 94 | 1,024 | 58.4 |
| Slow failure | 354 | 0 | 132 | 1,024 | 58.5 |
| Replay saturation | 45 | 0 | 73 | 128 | 58.8 |

Slow mirrors recorded 268,326 capacity skips and 596 header timeouts; optional
work stayed at four tasks and 256 KiB. Status failover recorded 10,469 bounded
disposal timeouts, slow failure 5,333. Replay saturation recorded 257,802 server
rejections with `kind=replay_memory`, plus client upload/transport failures,
while successful traffic continued at 45/s. Every case ended with all resource
permits returned and zero tracked gateway tasks. These runs, the hard bounds, and
the cancellation tests establish bounded work; RSS includes measurement arrays and
fixture tasks, so it is not a long-term gateway-only memory curve.

## Client pool reuse

`RuntimeSnapshot::client()` reads an immutable map and clones the prepared client;
it takes no global write lock. Transports are built only during preparation and
published with the graph. Steady plain/auth traffic used 17 upstream TCP
connections for roughly 85,000–100,000 requests per case. Reload deliberately
rebuilds transports: 30 generations per case produced roughly 450–470
connections. Pinned old generations drain while new requests use the new pool,
so pools are reused within a configuration generation, not across generations.

## Budget sizing

For this 16-client profile, primary admission 32 leaves room for the four
long-lived sessions. Four slow mirrors retain at most 256 KiB of shared 64 KiB
replay bodies. A 128 KiB replay pool admits at most two full reservations, and a
primary budget of two against 20 ms upstream work admits roughly 100 successful
requests/s. The benchmark exercises these rejection paths instead of hiding their
costs behind an unbounded queue.

Size primary admission from expected concurrency (arrival rate × full response
lifetime), including streams and WebSockets. Reserve replay capacity by the
configured per-body cap, not average bytes: the 64 MiB / 2 MiB defaults allow 32
simultaneous full reservations. Mirror concurrency and lifetime set both retained
request memory and maximum optional work: when every job reaches the 200 ms
lifetime, four slots complete about 20/s; in this profile the 100 ms header
deadline expires first, giving about 40/s. Higher coverage needs capacity backed
by measured latency and memory headroom.

The process defaults stay at primary 1,024, mirrors 64, replay body 2 MiB, and
replay pool 64 MiB: local micro-workloads do not justify other ceilings for every
deployment. Use the smaller measured profile for comparable workloads and tune
timeouts to the upstream's tail latency. The signing defaults protect unrelated
I/O; more queued work does not add CPU throughput. Watch signing queue
wait/rejections, replay skips, and header/body latency together before adjusting
limits (instruments in [config-v1.md](config-v1.md); signing in
[internal-context-operations.md](internal-context-operations.md)).

## Combined verification

`benchmark_gateway.py --verify` runs three fresh-process release repeats of 16
clients for three seconds: four status failover, eight slow mirror with 64 KiB
bodies, and four short local responses, alongside two live HTTP streams and two
WebSockets. During traffic it performs ten configuration reloads and one mTLS
reload, rejects missing and invalid client-key files without replacing the active
snapshot, disconnects one HTTP and one WebSocket client, and sends primary/replay
overload probes (`503`). Shutdown cancels the active mirrors and remaining live
connections.

| Repeat | Successful traffic requests | Short header p99, ms | Mirror / tracked task peak | Replay peak, KiB | Final permits / tasks |
| --- | ---: | ---: | --- | ---: | --- |
| 1 | 84,835 | 0.620 | 4 / 6 | 512 | 32 primary, 4 mirror, 1 MiB replay / 0 |
| 2 | 85,157 | 0.609 | 4 / 6 | 512 | 32 primary, 4 mirror, 1 MiB replay / 0 |
| 3 | 86,555 | 0.596 | 4 / 6 | 512 | 32 primary, 4 mirror, 1 MiB replay / 0 |

Traffic totals exclude setup and the overload probes. Each repeat verifies that
the initial snapshot stays alive while its sessions run and is released on drain,
with all active-resource counters back to zero. The real metrics exporter checks
bounded timeout/capacity/reload labels and replay bytes. `stargate.gateway.duration`
and the upstream duration stop at response headers;
`stargate.gateway.transfer.duration` records upload, guarded response body, and
accepted WebSocket lifetimes with completion/error/timeout/cancellation/drop
outcomes.

`benchmark_gateway_backends.py --verify` runs twelve Redis correctness checks:
pre-auth admission with a counting authentication boundary, allowance retention
across reloads, subject rate and weighted quota, unknown selected limits,
admission before store overload, Redis wrong-type recovery, store deadline
recovery, atomic GCRA/token-bucket/quota allowances across two connection pools,
and shutdown. Identity injection is test only; limiter and store operations are
real.

## Before sizing a deployment

Supply the hardware and runtime worker count, sustained arrival rate,
request/response size distribution, live connection count, mirror coverage, store
topology, and latency/error targets. Repeat the workloads under those conditions
with external load generation, exported telemetry, and realistic upstream tails.
The local two-worker baseline is not a deployment SLA.

For three-replica cluster workload results, pool/memory budgets and the ingress
safety net, see [Cluster sizing](sizing.md).
