# Stargate - Project Context

## What It Is

IAM server + API gateway + OAuth 2.0 / OpenID Connect provider in Rust. Single
binary, two deployment profiles:

- **Edge**: SQLite + in-memory store (single node)
- **Cluster**: PostgreSQL + Redis (horizontally scalable)

The gateway uses the `stargate/v1` configuration model. Supplied YAML and admin
JSON must declare `schema: stargate/v1`; other identifiers are rejected.

This file is the single source of project context for coding agents.
`.claude/CLAUDE.md` (gitignored) only imports it; update this file when the
architecture changes.

## Workspace Structure

```
stargate/
├── src/               # Main binary
│   ├── main.rs        # Entry: init logging/telemetry/DB/services, Axum router, Hyper server (plain or TLS)
│   ├── api/           # Axum routers + handlers; IAM middleware; apps/ auth + console hosting
│   ├── aud/           # PostgreSQL -> Redis audit outbox relay (cluster only)
│   ├── cli/           # CLI: admin bootstrap, db migrate, config export/import, internal-context / jwt generate-key
│   ├── conf/          # Process-wide configuration: env readers, feature toggles, config dir
│   ├── ctx/           # Request context, propagation drafts, audit/authz projections; sign/ signer
│   ├── data/          # Persistence backends: db/ (SQL pool + repository service), store/
│   ├── err/           # Error catalog (ErrorCode) -> JSON responses; OAuth error envelope
│   ├── gate/          # Gateway runtime: snapshot lifecycle (snap/), request pipeline, transports
│   ├── iam/           # Identity and access services: auth, authz (ACE), sessions, users,
│   │                  #   passwords, OTP/MFA, federation state, OIDC client calls, bootstrap
│   ├── obs/           # Logging and telemetry (traces, metrics, logs)
│   ├── srv/           # Listeners, listener TLS, health, profile, banner, shutdown
│   └── web/           # Shared HTTP support: request, proxies, CORS/origins, headers, cookies, links
├── crates/
│   ├── ace/           # Access Control Engine (ABAC policy evaluation)
│   ├── ctx/           # Signed internal-context (`stargate-context` header) contract, issuer, verifier
│   ├── db/            # DB repo traits + sqlx implementations, TrustedAuditContext, outbox
│   ├── gate/          # Gateway config schema (cfg/v1.rs), compiler, runtime graph
│   ├── idp/           # External identity provider clients (Google, GitHub)
│   ├── jwt/           # JWT encode/decode/validation (typed tokens), keyring (`kid`-selected keys)
│   ├── lb/            # Load balancing, health checks, circuit breaker core
│   ├── lim/           # Rate limiting + quota
│   ├── oidc/          # Pure OAuth/OIDC provider helpers (PKCE, codes, refresh, claims, metadata)
│   ├── otp/           # Pure HOTP/TOTP + email/SMS OTP primitives
│   ├── pw/            # Passwords: Argon2 (tunable params + pepper), policy engine, generator, API keys
│   ├── smtp/          # Email delivery (lettre with rustls TLS)
│   ├── store/         # State store (DashMap / Redis)
│   └── tools/         # Shared duration parsing and hostname validation
├── apps/              # TypeScript frontends (see "Frontend")
│   ├── auth/          # Hosted login / auth-flow UI, served at /auth
│   ├── console/       # Super-admin console, served at /stargate
│   └── mail/          # Transactional email templates (react-email, build-time only)
├── migrations/        # sqlx migrations split by backend: postgres/, sqlite/
├── docs/              # Guides: config-v1, features, oauth-oidc-provider, oidc-conformance, multi-org,
│                      #   password-policies, health-probes, listeners, internal-context-*, cli, docker, api errors,
│                      #   gateway-performance (opt-in benchmarks and recorded results),
│                      #   redis-keys, redis-failure-bench, redis-topologies, production-checklist, audit-events, monitoring, sizing
├── k8s/               # Kubernetes manifests
└── benches/           # Criterion benchmarks; scripts/ has gateway, backend and Redis failure runners
```

Module boundaries in `src/` (each top-level name is 3-4 characters):

- `main.rs` composes the subsystems; `api` (HTTP) and `cli` invoke them.
- A function lives with the subsystem whose rules it implements; there are no
  catch-all modules (`utils`, `helpers`, `common`). Prefer private modules and a few
  explicit `pub(crate) use` re-exports over glob re-exports.
- `iam` imports neither `api` nor `gate`; the gateway uses `iam`. `web` is shared HTTP
  plumbing and orchestrates no login, signup, or upstream request. `ctx` describes,
  projects, and signs request facts; it decides no authorization. `data` depends on no
  handler; audit events are written in the repository transaction and `aud` only
  delivers them.
- `conf` holds process-wide settings only; a subsystem's settings stay with it
  (`gate/snap/config.rs`, `iam/otp/settings.rs`, `ctx/sign/settings.rs`, `iam/auth/jwt.rs`).
- The local `gate` and `ctx` modules share their names with the `gate` and `ctx` crates
  (as `data/db`, `data/store`, `iam/oidc`, `iam/otp` do one level down). Only the file
  that declares the module sees the local one under the bare name (`main.rs`,
  `data/mod.rs`, `iam/mod.rs`); elsewhere `gate::cfg` is the crate and the local module
  is `crate::gate`.

## Key Architecture

### Stack

- **Runtime**: Tokio (multi-threaded)
- **HTTP server**: Axum 0.8 on Hyper 1 (hyper-util), one tracked connection loop for plain HTTP and TLS
- **Middleware**: tower + tower-http (cors, compression-gzip, trace, normalize-path)
- **WebSocket**: hyper-tungstenite + tokio-tungstenite for upstream proxying
- **TLS**: rustls + tokio-rustls + hyper-rustls (ring provider)
- **DB**: sqlx (feature-gated `postgres` or `sqlite`)
- **Auth**: JWT (jsonwebtoken on its aws-lc-rs backend), Argon2 passwords, RSA/EC/HMAC signing
- **Serialization**: serde_json, serde-saphyr, MessagePack
- **OpenAPI**: utoipa
- **Observability**: tracing + OpenTelemetry (OTLP traces, metrics, logs)

### Identity and Access (`src/iam/`)

Application services for identity and access. `api` handlers and the gateway call
them; `iam` imports neither `api` nor the local gateway runtime.

- `auth/`: subjects, verified identity facts (`identity.rs`), credential/backing-state
  checks (`verification.rs`), session JWT config and keyring (`jwt.rs`,
  `jwt_keyring.rs`), login guard, JWT revocation (`revocation.rs`).
- `authz/`: ACE evaluation (`evaluation.rs`), rule management (`rules.rs`), the
  database-backed policy documents and their seed (`storage.rs`), super-admin checks (`admin.rs`).
- `sess/`: sign-in (`issuance.rs`: `start_user_session` returns the tokens; `api`
  adds the cookie and JSON), session registry (`registry.rs`), token minting (`tokens.rs`).
- `cleanup/`: durable post-SQL store revocations in both profiles (worker, retry and cached diagnostics).
- `user/`: signup requests, email verification, nicknames, display names (`profile.rs`).
- `pwd/`: Argon2 wrappers (`hash.rs`), effective policy, expiry and history
  (`policy.rs`), reset requests (`reset.rs`).
- `otp/`: OTP/MFA flows (see "OTP, Passwordless Login, and MFA").
- `fed/`: social sign-in state (`state.rs`).
- `oidc/`: provider state (codes, refresh families, parked interactions), the
  authorization request, back-channel logout, client JWKS, the outgoing client for
  OAuth client endpoints (`http_client.rs`). Its outbound policy blocks non-public
  destinations unless their exact IP appears in `OAUTH_CLIENT_ALLOWED_IPS`
  (validated at startup). DNS results are checked and pinned for the connection;
  literal IPs use the same policy, with no redirects or environment proxies.
  JWKS bodies are read incrementally with a 64 KiB cap.
- `boot.rs`: first super-admin and Console client bootstrap. `email_throttle.rs`: see
  "OTP, Passwordless Login, and MFA".

### Shared Support (paths under `src/`)

- `conf/`: strict env readers (`env.rs`), the edge data directory (`data.rs`, `DATA_PATH`,
  default `.stargate`, for `sqlite.db` and `memory.bin`), the config directory (`config_dir`,
  `CONFIG_PATH`), the public base URL (`public_base_url`: `OAUTH_BASE_URL`, else the
  issuer; never the listening host), the hosted apps' base paths (`apps.rs`, read by the app routers,
  links, and the Console's default callback), IAM host selection (`hosts.rs`,
  `IAM_HOSTS`, validated once at startup), and feature toggles (`features.rs`, below).
  Tests of process-wide state rerun one test of the binary through
  `conf::child_test::run`, which starts the child in its own empty working directory
  (never the parent's `.stargate`, so no shared JWT keyring) and fails unless the child
  reports exactly one test, so a mistyped test path cannot pass on a child that ran
  nothing.
- `ctx/`: request metadata and ingress headers (`request.rs`), lazy GeoIP; signed-context
  drafts (`propagation.rs`) and audit/authorization projections (`adapters.rs`).
  `ctx/sign/`: internal-context signer runtime, `settings.rs`, `material.rs` key/JWKS
  validation, `signing.rs` bounded CPU workers.
- `data/db/`: SQL pool init, PostgreSQL endpoint/TLS/creation settings (`settings.rs`),
  shared active-document/seed persistence (`config.rs`), and the repository service
  wrappers (`svc.rs`), and SQL pool observables (`metrics.rs`). Seed closures own file and validation rules. Revision queries
  return typed configuration kinds; unknown database kinds are errors.
  PostgreSQL fields go directly into
  `PgConnectOptions`, including unencoded credentials. Optional database creation
  uses the same credentials/TLS through the `postgres` maintenance database;
  concurrent-create errors are benign only for `42P04`, or `23505` on
  `pg_database_datname_index`, after a fresh existence query confirms the target.
  `data/store/`: selected profile interface; `memory.rs` persistence (backup at
  `DATA_PATH/memory.bin`, next to the edge SQLite database;
  `STORE_MAX_MEMORY_MB` (default 256) validated at startup and enforced like Redis `noeviction`:
  a full store evicts nothing and refuses new entries with `StoreError::Full`,
  except revocations; existing entries keep updating; limit checks follow
  `on_store_error`, other security state answers `503`; sizes are counted by the
  writes and credited by deletions, transactions settle the bytes `apply`
  actually changed, and a one-second sweep (`MemoryStore::sweep`) takes only due
  deadlines from a sharded expiry index, in bounded batches, without visiting
  the live entries. The index groups deadlines by second, rounding up for sweep
  eligibility; reads still enforce millisecond deadlines. Rounding adds at most
  999 ms before the next sweep tick, plus scheduling/processing time. The index
  is outside the memory estimate; size process memory using `docs/sizing.md`),
  `redis.rs` init/readiness and
  Redis TLS/credential settings (`settings.rs`). Redis uses verified TLS for
  `rediss://`, public roots by default or `REDIS_CA_FILE`, and
  separate credentials without URL encoding. Redis must run with `maxmemory` set
  and `maxmemory-policy noeviction`: an eviction policy can delete sessions and
  revocations (`docs/redis-keys.md`, "Memory policy"). The store, limiter, and audit relay
  share the same pool; URL credentials cannot be combined with separate fields.
  `REDIS_MODE=standalone` (default) uses one endpoint; `cluster` reads comma-separated
  seed URLs from `REDIS_URL`, discovers all nodes and routes to the master of each
  slot. `sentinel` resolves `REDIS_SENTINEL_MASTER` through the comma-separated
  `REDIS_SENTINEL_URLS`, verifies `ROLE` and closes every old-primary socket
  when discovery changes primary. Reconnection, `READONLY` and `NOREPLICAS` resolve again.
  After first use, a shared monitor polls every Sentinel independently every 500 ms,
  reusing one connection per seed until an error or timeout. It checks the address
  and `SENTINEL master` configuration epoch so a stale minority cannot restore an
  older primary. Only the monitor accepts a lower epoch, and only when every round
  for five seconds (longer than Sentinel's two-second HELLO period) has more than
  half of the configured Sentinels replying with lower epochs, none with an equal
  or higher epoch, and the same lower announcement throughout; any veto or a round
  without that majority restarts the wait, and missing seeds supply no vote.
  Discovery waits for that decision and never lowers the epoch itself. New data
  sockets still require `ROLE`. New announcements close all old sockets before
  a replacement opens. With the default 250 ms connect timeout, no new command goes
  to the old primary after 750 ms from the first announcement, provided an updated
  Sentinel answers within that timeout; the full poll shares it. For timeout T the
  bound is max(500 ms, T) + T. Already dispatched commands retain their existing retry rules.
  While a primary opens, each Sentinel is polled about every 50 ms; another
  announced address cancels that opening. A failed address is tried only once
  per discovery pass.
  Sentinel authentication (`REDIS_SENTINEL_USERNAME` / `_PASSWORD`) and TLS
  (`REDIS_SENTINEL_CA_FILE`, verified `rediss://`) are separate from Redis.
  In Sentinel mode `REDIS_URL` supplies Redis database/credentials/TLS, with
  its address replaced by discovery. Other modes fail startup. Each pool entry keeps one
  socket per node; confirmation adds a separate entry. All seeds use the same
  credentials, TLS mode and database 0. Redirects and refused commands may retry;
  commands with lost replies are not replayed by the Cluster client. On standalone and Sentinel
  Redis, explicitly idempotent revocations and the reads in their registry flow
  may reconnect once after a dropped socket (see the retry rules below).
  Node sockets use the same
  capability checks, TLS and credentials as standalone sockets. The positive
  `REDIS_CONNECT_TIMEOUT_MS` (default 250) bounds opening each socket, including
  TCP, TLS and authentication, and the entire Sentinel poll; request budgets
  also include that wait. The response
  timeout remains 5s and also bounds cluster retries. Silent sockets are probed
  before reuse after a second without replies, and replaced if the probe fails or
  stays unanswered for another second. RESP3 disconnect notifications invalidate
  closed idle sockets before reuse. Guide: `docs/redis-topologies.md`.
  `crates/store/src/keys.rs` owns every state-key name:
  `stargate:v1:{<entity>}:<name>[:<qualifier>...]`. The version is part of the
  root, every key carries one entity hash tag (co-accessed keys share it), and
  batch operations split by tag so a Redis Cluster slot never mixes entities.
  `store::Transaction` writes keys of one tag together while its requirements
  hold (one Lua script; the memory store applies transactions one at a time and
  its transaction keys are written only by transactions); one across tags is
  rejected before it is sent.
  The pool opens connections on demand and requires `COMMAND INFO HEXPIRE`
  to succeed on every socket (Redis 7.4+ or Valkey 9.0+). An unavailable or
  unsupported backend does not block startup. The security-state request budget
  (`REDIS_SECURITY_TIMEOUT_MS`, default 1000) includes ingress and all security
  store waits. Store outages yield `503 auth.state_unavailable` (OAuth keeps its
  error envelope), with `Retry-After: 10`, for session, revocation, API key,
  OAuth state, OTP/MFA, password-reset and signup state; conflicts and other
  internal failures stay `500`. Optional replication confirmation
  uses a separate pool connection and a plain pipeline containing the security
  write and `WAIT`. It covers session logout/revocation, token revocation and
  revoked API key cache deletion. Standalone and Sentinel `delete_confirmed` and
  confirmed transactions of only unconditional deletions may reconnect once
  after a dropped socket, even with confirmation disabled. Every deletion forces
  propagation even when the key is already absent; a retry resends the whole
  write + `WAIT`, never a bare `WAIT` on the new socket. Session registry revocations
  use `with_revocation_retries` for `GET`, `EXISTS`, `HKEYS`, `HGETALL` and
  index-field deletion on the ordinary pool. Reads and index cleanup share the
  request budget across attempts; bulk work and confirmation keep their own
  timeout policies. Timeouts, server errors, consuming reads, counters, CAS and conditional
  transactions are never retried after a lost reply. A second failure is returned;
  durable post-SQL cleanup is handled separately by `iam/cleanup` (below).
  The default replica target is zero. Guide: `docs/redis-keys.md`.
  `REDIS_KEY_PREFIX` (empty by default) is prepended literally before that root,
  including batch/atomic operations and limiter Lua keys. Hash fields are
  unchanged. Audit streams use explicit `AUDIT_REDIS_STREAM` and `AUDIT_ACK_STREAM`
  names without the schema or prefix. Changing the schema version or the prefix hides existing
  sessions, revocations and counters; coordinate migration/draining across
  replicas. Guide: `docs/redis-keys.md`.
  A configured `REDIS_CA_FILE` requires `rediss://`; a cleartext URL fails startup.
- `obs/`: logging (`logging/settings.rs` parses the format and sinks), and the
  telemetry provider (`telemetry/metrics.rs`, `telemetry/propagation.rs`). OTLP
  HTTP export uses a blocking client because SDK batch workers run outside Tokio.
  Logs go to stdout by default; `LOG_FORMAT` defaults to pretty in debug and JSON in
  release. Optional files remain JSON. ANSI requires a stdout terminal and a text
  format. The server validates settings before its banner and omits it in JSON
  mode; CLI output keeps its existing behavior. Server spans follow HTTP semantic
  conventions with matched route names and standard attributes; they omit query
  strings entirely. Duration histograms use seconds and explicit boundaries.
  JSON includes the current span
  and span list: request logs retain `request_id`, including in nested spans, and
  record the valid SDK `trace_id` when OpenTelemetry is active. With it disabled,
  `trace_id` stays absent; no synthetic trace id is generated. All three OTLP signals
  share resource attributes read by the SDK from `OTEL_RESOURCE_ATTRIBUTES`.
  `service.instance.id` defaults to a process-lifetime ULID when not explicitly set;
  the chart sets it to the pod name and also supplies pod/namespace attributes
  through ordered downward-API environment entries. The chart rejects duplicate
  `POD_NAME`, `POD_NAMESPACE` and `OTEL_RESOURCE_ATTRIBUTES` settings.
- `srv/`: the listener manager (`mod.rs`) with its validated settings
  (`settings.rs`), listener TLS (`tls.rs`), health lifecycle/probes (`health.rs`),
  profile validation, startup banner, shutdown signal and drain (`shutdown.rs`).
  `LISTENERS` declares named listeners with an address, planes, a TLS switch, and a
  connection cap; without it one implicit listener serves every plane on
  `0.0.0.0:$PORT` (see "Listeners"). All listeners bind before any serves, every
  connection gets hyper timeouts, HTTP/2 limits, `TCP_NODELAY`, and a slot from its
  listener's cap, and a failed accept backs off. Each request carries
  `srv::ConnectionInfo` (peer and the listener's name, planes, TLS, proxy trust): read
  connection facts from it instead of a process-wide setting.
  `srv::client_ip` resolves the client address once at ingress from the peer and that
  listener's `ProxyTrust` (`srv::proxy`), removes `Forwarded`, `X-Real-IP`, and every
  `X-Forwarded-*` field from an untrusted peer on every plane, consumes the
  client's hop-by-hop fields (`Connection` and what it names, keeping a WebSocket
  upgrade), and stores `srv::client_ip::ClientIp` in the request extensions.
  Logging and spans, ingress and
  admin limits, login guards, OTP, source-IP matchers, audit, and internal-context
  signing all read it from there. IPv4-mapped peers and forwarded addresses
  (`::ffff:a.b.c.d`) are read as IPv4. Per-address limits (ingress, login guard
  and its recognition, passwordless OTP throttles, anonymous and `ip_fallback`
  gateway limits) count `RequestExt::get_client_network`: the IPv4 address or the
  IPv6 block of the listener's `Ipv6Prefix` (`2001:db8:1:2::/64`, the address at
  128).
  `web::request::RequestExt::is_https` decides HTTPS per request through
  `tls::request_https(listener_tls)`: the receiving listener's TLS or the public base
  URL scheme (read once). It drives the `Secure` cookie attribute, HSTS, the request's
  own origin scheme, and the span scheme; `tls::over_https` is the pure test helper.
- `web/`: request extraction (`request.rs`), origins/CORS (`origin.rs`
  trusted-origin middleware, `cors.rs`; both read and validated once at startup;
  the CORS layer also admits the Console's `CONSOLE_PUBLIC_URL` origin, and only
  that origin, on `/oauth/token`, `/oauth/revoke`, `GET /i18n/{locale}`, and
  `GET`/`PUT /account/profile`),
  security and retry headers, the session and device cookies
  (`cookies.rs`), base and auth-app URLs (`links.rs`), limit headers and `429` answers
  (`limits.rs`), message envelopes.
  `cookies::session_cookie_name(secure)` is the shared session-cookie name
  (`__Host-jwt` over HTTPS, `jwt` over plain HTTP) and
  `cookies::device_cookie_name(secure)` the device one
  (`__Host-stargate_device` / `stargate_device`). Reading, creation, clearing,
  and upstream sanitization take them from there; forwarding strips every
  Stargate cookie (`cookies::is_server_cookie`).
- `api/middleware/`: IAM limits (`rate_limit.rs`, see "API Overview") and the feature
  gate (`features.rs`).
- `conf/features.rs`: capabilities an operator can switch off, read and validated once at
  startup (invalid values stop it). A disabled capability keeps its routes mounted and
  answers `404 feature.disabled` (`require_feature` middleware and `disabled` answer in
  `api/middleware/features.rs`): unmatched paths fall through to the gateway. Today:
  `SIGNUP_MODE` / `SIGNUP_ALLOWED_DOMAINS` (see "Passwords" > Signup),
  `PASSWORDLESS_LOGIN_ENABLED` (see "OTP, Passwordless Login, and MFA"),
  `CONSOLE_ENABLED`, and each social provider (on when its client id and secret are both
  set; one alone stops startup). `GET /account/features` (public) lists the sign-in
  options for the hosted apps; `/admin/health` reports `features`.
  Guide: `docs/features.md`.

### Listeners

`srv::settings` reads and validates `LISTENERS` and, for each declared name,
`LISTENER_<NAME>_ADDRESS`, `_PLANES`, `_TLS`, `_MAX_CONNECTIONS`,
`_TRUSTED_PROXIES`, and `_IPV6_PREFIX` once at startup. Invalid or duplicate
names, shared addresses, incomplete addresses, unknown planes, a management plane
sharing its listener, TLS on a management listener,
`PORT`/`TLS_ENABLED`/`MAX_CONNECTIONS`/`TRUSTED_PROXIES`/`IPV6_PREFIX` alongside
`LISTENERS`, an invalid proxy entry or prefix, an unknown `LISTENER_*` variable,
and a declared configuration without `JWT_ISSUER` all stop it.
Without `LISTENERS` the implicit listener is `0.0.0.0:$PORT` with every plane,
`TLS_ENABLED`, `MAX_CONNECTIONS`, and its own `TRUSTED_PROXIES` and
`IPV6_PREFIX`. The IPv6 prefix (48–128, default 64; 128 on internal listeners)
is how many bits of an IPv6 client address per-address limits count. Names are 1–32
ASCII letters or digits starting with a letter; addresses are literal IPs with a
port, IPv6 included. A listener serves only the planes it declares: with
`LISTENERS` and no listener for the management plane, `/livez` and `/readyz`
answer nowhere and startup logs a warning.

Proxy trust is per listener and empty by default: only a peer in
`LISTENER_<NAME>_TRUSTED_PROXIES` (the implicit listener: `TRUSTED_PROXIES`) may set
forwarding headers. Trust is a list of sources (`srv::proxy::ProxyTrust`; today only
addresses and CIDR blocks, so a proxy certificate can join later). The same plane on
two listeners keeps two trust boundaries: an internal listener ignores forged
`X-Forwarded-For` while the ingress listener accepts it.

`main.rs` builds one router per listener with `api::listener_router` and applies
the gateway extension, security headers, and tracing once, never per connection;
`srv::serve` binds them all, logs each one, and runs the accept loops. TLS
listeners share `TLS_CERT` and `TLS_KEY` and offer ALPN `h2` and `http/1.1`.
Per connection: a 10 s first-request and header-read timeout (it also closes a
mute connection, a client that stops after the HTTP/2 preface, and an idle HTTP/1
keep-alive connection), a 10 s TLS handshake timeout, 100 HTTP/2 concurrent
streams, a request header block of 32 KiB (`MAX_HEADER_SIZE`, the HTTP/1 read
buffer and the HTTP/2 decoded list), 100 HTTP/1 header fields (`MAX_HEADERS`), a
30 s keep-alive PING with a 10 s timeout, `TCP_NODELAY`, and a slot from the
listener's connection cap (default 1024); a failed accept backs off 100 ms.
Over-limit request headers answer `431`. IAM JSON bodies have an explicit
2 MiB cap (`MAX_IAM_BODY_SIZE`), answered with
`413 request.payload_too_large`; OAuth endpoints whose body is a form keep their
protocol error (`400 invalid_request` in the RFC 6749 envelope). The gateway
keeps its own replay limits.
Upgraded WebSockets leave the cap and are bounded by gateway admission, and a
proxy that reuses connections needs an idle timeout
below 10 s (Traefik: `serversTransport.forwardingTimeouts.idleConnTimeout`).
Every request carries `srv::ConnectionInfo` (peer, listener name, planes, TLS,
proxy trust) and the resolved `ClientIp`; handlers read the client address from
`RequestExt` and never extract `ConnectInfo`. Tests that build a request
themselves insert `ConnectionInfo` (and run `srv::client_ip::prepare` when they
exercise forwarding headers). Guide: `docs/listeners.md`.

### Gateway Runtime (`src/gate/`)

`gate::init` builds the runtime; `gate::service` is mounted as the Axum
`fallback_service`. Request flow:

1. Pin the active `RuntimeSnapshot` (graph, balancers, limiter, prepared clients,
   version) and the independent `PolicySnapshot` (ACE engine + revision); acquire
   process admission (`503 gateway.overloaded` when exhausted).
2. Charge the mandatory `ingress.limit` to the gateway plane's bucket
   (`{ip:<net>}:ingress:gateway`) of the client network the server resolved once
   at ingress, bounded by `ingress.timeout` (default 250ms):
   `429` on denial; store errors/timeouts pass by default (`on_store_error: allow`),
   or return `503` with `deny`, before any credential check or route match.
   The listener already removed `Forwarded`, `X-Real-IP`, and every `X-Forwarded-*`
   field from an untrusted peer before routing, and consumed the client's
   `Connection` field with every field it nominated plus the fixed hop-by-hop
   list (a WebSocket upgrade keeps `Connection: upgrade` and `Upgrade:
   websocket`). Capture the original peer and host; operator middleware may then
   supply forwarding metadata, and a client `Connection` header can no longer
   remove it.
3. Canonicalize the path with `gate::canonical_path` (also used to compile
   path matchers and middleware prefixes). Decode RFC 3986 unreserved bytes,
   uppercase other escapes, encode literal non-ASCII bytes and keep the trailing
   slash and query. Compute `gate::comparison_path` once for all path matchers,
   including regexes. It decodes printable ASCII except `%2F` and `%25`.
   Match compiled v1 routers in descending `priority`, declaration order for ties.
   Only the selected router can permit `%2F` with `allow_encoded_slashes: true`.
   Malformed escapes, backslashes, empty interior segments and dot segments return
   `400 gateway.path_invalid` even with this option. Segment checks include
   encoded separators and ignore path parameters for dot segments.
   Unmatched valid paths return `404` without verifying credentials.
4. Verify API key / JWT / OAuth token only when the router has policies that use
   identity (auth, access control, rate limit or quota). Routes with no policies
   use an anonymous identity, including for upstream context. An anonymous
   request charges no subject rate limit unless its route carries a `rate_limit`
   policy: only ingress bounds its network. A verified subject on a route
   without one still charges the implicit `default` limit, keyed by the subject.
   The `token`, `access_token`, and `jwt` query parameters are read only when an
   attached `auth` policy sets `allow_query_token: true`.
5. Apply route middlewares (path rewrite, preserve host, header transforms).
   `strip_prefix` compares like a path matcher and removes the matching canonical
   segments. `replace_path_regex` sees the canonical path. Canonicalize and check
   each rewrite before continuing. Signed context binds `original_path` to the
   canonical path before rewrites and `path` to the dispatched path.
6. Apply policies in fixed order: auth, access control, rate limit, quota.
7. Build an execution tree that keeps each service's failover rules and mirrors;
   weighted choices and mirror sampling are deterministic per request; upstream
   selection happens when execution enters a leaf.
8. Decide replay eligibility from the method (`GET`, `HEAD`, `OPTIONS`, `TRACE`,
   `PUT`, `DELETE` may fail over; `POST`/`PATCH` dispatch once, regardless of
   `Idempotency-Key`), buffer only when needed, then execute HTTP, WebSocket, or
   direct response and apply response headers. Before each upstream dispatch,
   complete forwarded headers using the original connection peer and host:
   append the peer IP once, preserve middleware output, and fill missing
   proto/host values with the actual listener TLS scheme and original host.
   These facts survive replay, failover, and mirrors; normalization precedes
   internal-context sanitization and signing. Each router's WebSocket limits
   bound messages and frames on both sockets. On IAM hosts (every host without
   `IAM_HOSTS`), upstream `Set-Cookie` for the `jwt` or `__Host-jwt` session
   cookie or the `stargate_device` or `__Host-stargate_device` device cookie is
   dropped (names matched case-insensitively).

Modules: `snap/` (snapshot lifecycle: `config.rs` database documents, seed, preparation and saves,
`runtime.rs` preparation/publication, `reload.rs` text activation, `body.rs` pinning during streaming),
`metrics.rs` (current-snapshot target diagnostics), `resources.rs` (process admission, memory permits, tracked tasks), `transport/`
(prepared outgoing HTTP/TLS/mTLS clients), `limits.rs` (ingress bucket key, limit
selection/validation), `request.rs` (orchestration), `authentication.rs`,
`middlewares.rs`, `routing/`, `policies/` (`ingress.rs`, `limits.rs`, `org_limits.rs`
cached org overrides, invalidated through `gate::invalidate_org_limits`),
`execution/` (`plan.rs`, `replay.rs`, `mirrors.rs`, `disposal.rs`), `upstream/`
(`attempt.rs` attempt numbering + health feedback, `http.rs`, `headers.rs`,
`internal_context.rs` per-attempt signing, `websocket/`), `response.rs`,
`lifecycle/` (deadlines, cancellation, guarded bodies), `tests/`, `performance/`
(opt-in workloads).

### Gateway Config v1

Minimal `config.yaml`:

```yaml
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 600
      replenish_1_per: 5ms
```

Top-level objects: `ingress` (mandatory per-client, per-plane admission), `limits` (named
`gcra` / `token_bucket` / `quota_tracker` specs; `default` is required),
`runtime` (budgets/deadlines), optional `mtls` (upstream CA + client identity),
and `http.{upstreams,services,middlewares,policies,routers}`.

- Matchers: method, host, path (`exact`/`prefix`/`template`/`regex`), header,
  query, cookie (`eq`/`prefix`/`suffix`/`contains`/`regex`/`present`/`one_of`),
  source IP/CIDR, and `all`/`any`/`not`.
- Middleware: `strip_prefix`, `add_prefix`, `replace_path_regex`, `preserve_host`,
  `request_headers`, `response_headers`.
- Services: `load_balancer`, `weighted`, `mirror`, `failover` (`on_status`),
  `direct_response`.
- Policies: `auth` (strategies `jwt`, `api_key`, `oauth`; OAuth requires an exact
  `audience` and a live linked session; `allow_query_token: true` opts a route
  into reading the `token`, `access_token`, and `jwt` query parameters),
  `access_control`, `rate_limit`, `quota`.
  Org-scoped limits have `on_missing: skip | ip_fallback | deny`. Quota windows
  up to an hour stay in the state store; day, week, month and year keep a
  durable balance in SQL (`timezone` required, `anchor_day` for a billing
  month) and are always fail-closed. A long quota belongs to an authenticated
  subject or an organization: compilation rejects it with `ip_fallback` or, at
  subject scope, on a router without an `auth` policy. `lim::DurableQuotas`
  keeps a replica's reserved batches across generations of the same named quota.
  Each bucket retains its charged units and window bounds when its calendar
  changes. The new calendar starts at the stored end. Each named quota's
  activated definition controls SQL reservations. Saving a configuration for
  restart leaves the definitions active. A snapshot with a retired definition
  can consume previously reserved units and fails closed on new reservations.
- Upstreams: `transport.connect_timeout`, `transport.protocols` (`http1`/`http2`;
  WebSocket needs `http1`), `load_balancer.liveness_probe` and `circuit_breaker`
  (`fail_threshold` 3, `cooldown` 30s), optional `internal_context.audience`.
  HTTP and WebSocket connectors set `TCP_NODELAY`. HTTP pools retain up to
  32 idle sockets per origin with a 30s idle timeout. The regular HTTP/2 client sends PINGs
  after 20s without traffic, including on idle connections, with a 5s ACK deadline.
  With a stream open, the dedicated gRPC client sends a PING after 300s without
  traffic and waits 20s for an ACK, including on receive-only streams. The pool
  closes idle connections without open streams before the first gRPC PING.
  The interval respects the default 5-minute minimum between data-free gRPC PINGs.
  Probes support HTTP and gRPC health checks; gRPC probes require HTTP/2.
  Both use a client prepared once per upstream with its TLS trust and client
  identity. The load balancer never creates a fallback probe client.
  `liveness_probe.timeout` defaults to 2s and must be positive and representable;
  it bounds connection establishment and the total probe request. HTTP probes
  use HTTP/2 prior knowledge and TLS ALPN `h2` when HTTP/1 is disabled.
  `forward_credentials` defaults to false, removing Authorization, API keys,
  the `jwt` and `__Host-jwt` session cookies, the `stargate_device` and
  `__Host-stargate_device` device cookies, and token query parameters before
  dispatch. Other cookies use tolerant byte-based removal unless internal
  context requires strict parsing.
  Malformed query parameter names are retained without internal context; with
  internal context they are rejected as `400 request.invalid`. Credential
  forwarding travels with the selected upstream, separately from ingress facts.
  Opt in for a backend that validates the credentials;
  this cannot be combined with internal context. Proxy-Authorization and
  Connection-nominated fields are always removed as hop-by-hop headers.
- Routers: `response_mode: stream` for long-lived responses (default `finite`).
  Optional `timeouts.request` and `timeouts.upload_idle` override runtime values;
  `none` is allowed only for streams. Optional `websocket.max_message_bytes`
  (default 8 MiB) and `websocket.max_frame_bytes` (default 1 MiB) bound both
  sockets of a proxied WebSocket. gRPC requires an HTTP/2 upstream and sends
  the remaining `grpc-timeout` on every attempt; it returns gateway errors and
  stream failures as gRPC status, and records completed statuses.
- `runtime` defaults: primary 1024 / mirror 64 slots, replay 2 MiB per request /
  64 MiB total, upload idle 15s, connect 5s, response headers 30s, body idle 30s,
  mirror 5s, request 60s. Capacity fields require a restart.
- Ingress and rate/quota policies accept `on_store_error: allow | deny` (default
  `allow`). Ingress also governs IAM ingress and the admin principal limit.
  `ingress.timeout` is shared by all traffic checks for one request, including Redis
  connection waits. An exhausted check immediately follows its failure policy. Failed-open checks produce no allowance headers; configuration
  errors remain `500`. `gate/limits/store.rs` shares enforcement and process-lifetime
  degradation indicators across generations and application points. Indicators
  expire 60s after the last store error or clear on a subsequent successful check;
  `/admin/health` exposes the aggregate and a `limits.points` map. Expiry does not
  replace Redis diagnostics. Clock failures remain internal 500s, fail-closed.
  Organization override SQL failures always return `503 gateway.organization_limits_unavailable`,
  independently of the traffic store failure policy.
- Subject `attrs.rate_limit` / `attrs.quota` pick named limits; unknown names fail
  with `500 gateway.limit_configuration_invalid` (no silent fallback).

Full reference: `docs/config-v1.md`.

### Traffic Management

Implemented: weighted splits, mirrors (bounded disposal of discarded bodies),
failover on transport error, incompatible gRPC upstream protocol, and selected
statuses with per-service boundaries,
direct responses, catch-all fallback routes, replay buffering, per-upstream
protocol policy, finite/stream deadlines, WebSocket proxying, upstream mTLS,
signed internal context, gRPC over HTTP/2 with unary and streaming calls.

Partial: the circuit breaker (probes + live traffic; transport errors and
502/503/504 trip it, mirrors do not) is per-process, not shared across cluster
nodes, and its trip statuses are not configurable.

Missing: retry with backoff, request hedging, gRPC-Web, GraphQL-aware
routing, first-class SSE handling, geo-aware matchers.

### Internal Context

Upstreams with `internal_context.audience` receive a fresh RS256-signed
`stargate-context` header per attempt (`crates/ctx`). The header is reserved:
middleware and direct responses cannot set it. Keys come from
`stargate internal-context generate-key` (never generated at startup); public keys
are at `/.well-known/stargate-context-jwks.json`, separate from the OIDC JWKS.
Docs: `docs/internal-context-contract-v1.md`, `-consumer-guide.md`, `-operations.md`.

### Audit (transactional outbox)

Producers build the versioned raw-event contract and store its immutable JSON
in `outbox_events` in the **same transaction** as the mutation. `crates/db`
mutators take a `TrustedAuditContext` (actor, request facts, scope from
authenticated/persisted state). All `/admin/*` events are `control_plane`.
No in-process buffer. Login/logout events are not produced.
System seeds, configuration imports and bootstrap use
`TrustedAuditContext::system_control_plane()`; credential rehash keeps its
application boundary.

- **Edge**: no relay; rows stay pending (`published_at = NULL`).
- **Cluster**: one relay per process (`src/aud/relay.rs`) claims pending rows in
  `seq` order with `FOR UPDATE SKIP LOCKED`, publishes to `AUDIT_REDIS_STREAM`
  (default `audit.raw`) as a single `payload` field, then marks them published and
  commits. At-least-once: consumers dedupe on `event_id`. Errors roll back and back off.
  With `AUDIT_STREAM_CONSUMER_GROUPS`, the relay
  trims only below the oldest protected ID across groups (pending first, otherwise
  last delivered), including while paused. XADD never trims in this mode; stream
  capacity pauses new claims, retaining the backlog in SQL. Without groups, MAXLEN
  can discard unarchived stream entries. Cluster maintenance prunes in batches
  with SKIP LOCKED. It measures `AUDIT_OUTBOX_RETENTION` (default 30d) from
  publication with acknowledgements disabled, or from the successful archive
  outcome when enabled. Dead-lettered rows survive both modes.
  Cached audit diagnostics feed observable metrics, `/admin/health` and the Console,
  without changing readiness. Contract and consumer setup: `docs/audit-events.md`.

With `AUDIT_ACK_STREAM` set, the relay consumes archive acknowledgements in
bounded nonblocking batches even while paused. It creates its group from `0`
at startup and on `NOGROUP`, recovers pending entries through a shared consumer,
and commits ordered SQL updates before `XACK`. Successful outcomes (`stored` or
`duplicate`) override dead-letter outcomes. Invalid entries and unknown IDs are
acknowledged without updating a row. A failed or incomplete read defers
republication while new rows can still go out when stream capacity allows.
The relay resends immutable payloads with capped per-row exponential backoff and
one batch per replica per relay interval. With protected raw groups, republication
uses the oldest queued position observed before reading acknowledgements, with
an observation delay and a clock margin each capped at 60s or the timeout if
shorter. The archive must create and recreate its raw group from `0-0`. Deploy
an archive writing acknowledgements, upgrade all replicas, then enable them.
The outbox stores the archive outcome, reason, time, publication attempts and
next deadline. Row states are derived as `pending`, `published`, `archived` or
`dead_lettered`; the admin API filters by all four and reports the outcome, reason,
acknowledgement time, attempts and next deadline only when they are present.
The local live suite is `python3 benches/scripts/test_audit_relay.py`.

Super-admins read delivery state via `GET /admin/outbox-events[/{event_id}]` (read-only).
On PostgreSQL the `CHAR(26)` ID filters bind `bpchar` (`backend::CHAR_CAST`) to stay on
their indexes; `char(26)` would truncate a longer value into a match.

### Durable store cleanup

SQL mutations that delete a user, organization, membership, service account or API key,
revoke an API key, or change a password append `store_cleanup` intents in their own
transaction. They retain the affected user IDs and API-key hashes even after cascade
removal. HTTP handlers attempt the same queue immediately; a worker in both profiles
retries pending rows with persisted exponential backoff (1s to 300s). A PostgreSQL row
lock covers each execution and its completion. Background claims use `FOR UPDATE
SKIP LOCKED`; explicit claims use `FOR UPDATE` with `SET LOCAL lock_timeout = '5s'`,
wait for the existing owner and recheck completion. A timeout is an error, never
success. SQLite's writer transaction also waits for its owner. The request and
other replicas cannot execute that intent together.
A lost process releases its claim and leaves the intent pending. Completed rows are
pruned after 30 days, at most 1000 per minute; pending rows are never pruned.
`/admin/health.cleanup` and `stargate.iam.cleanup.*` metrics expose the cached backlog.
Super-admins list pending rows with `GET /admin/store-cleanup` and bypass backoff with
`POST /admin/store-cleanup/{id}/retry`. Payloads stay private. Guide: `docs/store-cleanup.md`.

`commit_confirmed_rebuilt` is explicit caller consent for one dropped-socket retry on
standalone or Sentinel Redis; with Sentinel the retry opens its socket through discovery,
so it reaches the rediscovered primary, never the old one. Its constructor rebuilds the atomic transaction and optional WAIT
pipeline for every attempt. `login_generation::invalidate_with_ttl` generates a fresh nonce in
that constructor: a retry cannot restore a value observed before another revocation.
Conditional transactions are rejected; counters, CAS and arbitrary partial pipelines
are not retryable. Worker retries also start a fresh invalidation. Bulk revocations
retain index fields for session deletions whose replication confirmation fell short,
so the durable retry can confirm the same session keys even after the master deleted them.

### Sessions

Each login has a stable JWT `sid`, shared by native access/refresh tokens and
linked user OAuth/OIDC tokens. A session's state shares the `{s:<sid>}` tag
(`store::keys::session`): the subject (`:subject`), the current native refresh
`jti` (`:refresh`) and the record (`:session`: owner, org, times, linked OAuth
client ids, `amr`, login generation). The per-user index `{u:<user_id>}:sessions` (sid → org,
expiry) names a user's sessions; no key lists every session.
Registration, native renewal (refresh `jti`, record times and subject TTL),
record updates (`touch_session`, `register_session_client`, `add_otp_factor`),
subject publication and revocation each change the session's keys in one
`store::Transaction`, and every write after registration requires the state it
read: a concurrent revocation always wins, nothing stops halfway. The index
changes in its own command: a session is indexed before its tokens exist,
renewal extends the entry first and revocation removes it last, so an entry may
outlive its session but a usable session is always indexed. `revoke_claims`
ends a refresh token's (or `jti`-less token's) session through the registry.
Password logins read the persistent per-user `{u:<user_id>}:login-generation`
before loading their credential. Every session record keeps the generation it was
confirmed with; an organization switch inherits it from the old session, passwordless
challenges read it when the background task stores them, and social callbacks read it
once the provider returns the account. Full revocation atomically replaces that
generation and deletes `login-known` before reading the session index. After
registration and reconciliation every path that creates a session confirms the
generation before returning tokens: a password login does so while writing its client
network, the others only compare. A stale login fails and revokes its newly registered
session. Pending login MFA challenges carry the generation through completion; JSON
and OAuth form logins use the same fence. Deleting a user makes the next cleanup
write the generation with a lifetime longer than any in-flight challenge, so the
marker does not outlive the user forever.
User-delegated OAuth access tokens need a `sid` for a live session owned by the
token's `sub_id` on the admin API, profile, UserInfo, introspection, and gateway.
The record must be unexpired and the versioned subject under the same `sid` must
decode as a user with the record owner's ID (`load_active_session` reads both
concurrently; an unreadable record or subject reads as no session). Revocation
deletes a session's state even when its record is unreadable.
Client-credentials tokens are sessionless. OAuth refresh requires the family's
live session. Gateway verification combines token revocation and subject retrieval
in one guarded store read. Session-bound revocations use `{s:<sid>}:revoked:<jti>`;
sessionless revocations use `{j:<jti>}:revoked`. Revocations are transaction writes
in both profiles; the in-memory guarded read shares their transaction lock.
Identities are never cached locally, so completed revocation and logout take effect
on the next verification. The gateway caches only OAuth client enabled/audience
metadata (`iam/oidc/client_cache.rs`) for five seconds from the SQL read's start.
Admin client mutations discard the local slot after commit, including in-flight
loads; other replicas observe changes within that TTL. Provider client reads,
secrets and first-party trust checks remain uncached. Admin endpoints list and
revoke sessions, and a native refresh-token replay revokes the entire session.

`GET /admin/sessions` returns cursor pages (`iam/sess/listing.rs`): users come
from SQL in descending id order (only members with `organizationId`), sessions
from each user's index newest first, each checked like `load_active_session`. A
page examines at most 1000 users, so it can be short while `nextCursor` is set.

After an attribute, profile, or membership write commits, IAM rebuilds each active
session's stored `Subject` from SQL, keeping its org and reading the current role.
Registration reconciles the new subject before returning tokens. Each publication
reads the session subject revision, then reads attributes and the selected membership
in one SQL query. The store atomically replaces the observed value, increments its
revision and retains its expiration. A conflict retries both reads. A delayed write
cannot overwrite a later publication, and the SQL connection is free while Redis
is pending. If publication observes a missing membership, it revokes only the
session it read. Sessions opened after readmission keep their current role. Native refresh extends
the subject's TTL and OAuth refresh leaves its value and TTL alone. Post-commit
errors are logged. A failed update can leave the subject stale until a successful
update or the session ends.
Every function in `iam/sess/registry.rs` that ends sessions (`end_session` for a user's
own logout, `revoke_session`, `revoke_all_sessions`, `revoke_org_sessions`) also
notifies the linked clients through OIDC Back-Channel Logout (`iam/oidc/backchannel_logout.rs`).
Each record also keeps how the user signed in (`amr`, RFC 8176), set by the sign-in
path through `start_user_session` (`iam/sess/issuance.rs`) / `NewSession`: `pwd`,
`pwd otp mfa` (password with login MFA), `otp` (passwordless), `fed` (Google/GitHub)
or `fed otp mfa` (Google/GitHub with login MFA). An email code verified in the session
(`PUT /account/mfa/challenges/{id}`) calls `add_otp_factor` (`oidc::authentication::with_otp`);
an org switch keeps the methods.

### Multi-Org

Users can belong to several organizations (role convention `owner`/`admin`/`member`);
each session acts in at most one org (`org_id` claim). At login: explicit `orgId`,
then `users.attrs.default_org`, then the oldest membership, else none.
`GET /account/organizations` lists, and switching mints a new session. The org
context feeds ACE and org-level limits. Guide: `docs/multi-org-guide.md`.

### Singletons / Runtime State

- Database pool (`DB`)
- Audit relay (cluster only)
- JWT config
- GeoIP database
- Gateway `RuntimeSnapshot` (`ArcSwap`): graph, balancers, limiter, prepared clients,
  version, exact document revision, generation-owned health probes
- ACE `PolicySnapshot` (engine + `sha256:*` revision)
- Internal-context signer (when configured)

### Configuration Storage and Activation

Gateway configuration and ACE rules come from the active `config_documents` rows in SQL.
On an empty database, startup seeds each kind once: the gateway from
`CONFIG_PATH/CONFIG_FILENAME`, and policies from `CONFIG_PATH/policies` (empty when absent).
A missing gateway seed fails startup. Existing documents take precedence over files.
Seeds are parsed and validated before persistence; an invalid seed creates neither
a document nor an audit event, so correcting the seed allows startup to retry.
Server startup and activation never create or write configuration or policy seed files
and use no file watchers. Explicit CLI exports can write the requested backup files.
Invalid active documents fail startup.

Admin configuration reads return the document revision, version, update time/actor, and
parsed config (or the stored YAML with `?format=yaml`), with an ETag. Writes require the
current revision, fully prepare the candidate before saving it, and append the version
with its safe audit event in one transaction. Conflicts return
`409 configuration.revision_conflict`. Successful saves publish immediately on the receiving
replica. Capacity changes are saved with `activation: restart_required` and retain the
current runtime until restart. If durable quota definitions also change, the admin
response includes `durableQuotaWarning` (affected names and restart advice), the
server logs it, and the Console shows a persistent localized warning. The first
replica starting that document activates its definitions (scale-up, crash recovery,
or rolling restart); other replicas fail new reservations for retired definitions
with `503 gateway.limiter_unavailable` until restarted. Restart all replicas together.
Pinned requests, bodies, mirrors, and WebSockets keep
their generation. Replacing TLS files alone does not reload prepared transports.
Publication retains the active pools for upstreams with the same target URLs,
protocols, effective connect timeout, and loaded TLS material.
The Console preserves gateway and ACE drafts on conflicts, fetches the latest
document separately, and offers explicit Reload or Overwrite actions with its
version, update time and actor. ACE reads and writes expose the same metadata.
An unchanged save keeps the existing generation when its document revision is already
active on this replica; it still activates the document when the replica is behind.
Cluster replicas subscribe to PostgreSQL `stargate_config` notifications emitted in the
same transaction as each new document version. A notification or listener reconnection
checks the active document revisions; `CONFIG_SYNC_INTERVAL_SECS` (default 30, integer >= 1)
provides periodic recovery from missed notifications. Failed activations retain the prior
snapshot and retry on the next tick; duplicate notifications do not retry the same failed
revision. Activation failures log once per revision, with a warning when a restart is
required. Database/listener errors are retried without stopping synchronization. Edge runs
the same periodic checks without a listener, so imports from another process sharing
its SQLite file apply without restarting. Synchronization stops
before the audit relay during shutdown. `/admin/health` reports this replica's active
`config.gatewayRevision` and `config.policiesRevision`.

ACE rules are managed separately via `/admin/access-control/rules` (GET, PUT with revision,
`/validate`, `/evaluate`) and `/admin/access-control/capabilities/evaluate`. Their database
updates publish the policy snapshot locally and propagate to cluster peers without bumping
the gateway config version. `# @id` / `# @description` comments above a rule are metadata.

### Kubernetes Deployment

The Helm chart (`k8s/stargate`) can route through Traefik v3 `IngressRoute`
resources (`traefik.enabled`, mutually exclusive with the standard Ingress).
`values-traefik.yaml` is a three-replica cluster example
with ingress restricted to Traefik and explicit egress rules. The chart declares
named listeners from `listeners` (one `LISTENER_<NAME>_*` set, ClusterIP Service,
and per-port NetworkPolicy rule each; probes on the management listener),
rejects a listener with `trustedProxies` unless the NetworkPolicy admits its
clients, and otherwise manages `TRUSTED_PROXIES` from a nonempty peer list. It
routes the admin host on `traefik.adminEntryPoint`, sets `CONSOLE_PUBLIC_URL`
from `traefik.adminHost`, manages `IAM_HOSTS` from the identity, Console, and
explicit `traefik.internalIamHosts` hosts (plain hostnames, empty by default),
and sets `JWT_ISSUER` from `issuer` (required with listeners), plus the four
signer path/issuer/kid variables when `internalContext.enabled`, mounting the
existing signing Secret read-only. Active managed settings reject
duplicates in runtimeConfig data and extraEnv. Optional gRPC routes use h2c with
higher priority only on API hosts; the identity host, ordinary HTTP and WebSocket
routes keep HTTP transport. Guide:
`k8s/stargate/README.md`, "Listener separation" and "Traefik in front".

In edge mode the chart sets the managed `DATA_PATH` from
`persistence.mountPath`; a custom path is mounted together with
`/app/.stargate` (bundled applications, email templates, signing keys) from the
same claim, while the gateway and policy seeds stay read-only.

An optional `traefik.rateLimit` middleware precedes every IngressRoute, including
admin and gRPC routes. Its in-memory IP buckets survive Redis outages independently
of Stargate. Allowances multiply with Traefik replicas and router instances; depth defaults to the
admin allow-list's IP strategy. The production overlay enables the backstop at
400/s, burst 1200: twice Stargate's ingress allowance, because one router can carry
more than one plane.

An optional Traefik IP allow-list protects the identity host's `/admin` and
`/stargate` prefixes. Its route takes priority over gRPC, and the public identity
routes exclude protected and ambiguous paths to prevent fallback around the
middleware. Administrators' browser IPs must be allowed; canonical `/auth` and
`/oauth` paths remain public. Direct Service access needs separate network controls.

An optional cluster-only pre-install/pre-upgrade migration Job uses dedicated
hook configuration and optional DDL credentials. It sets the chart-managed
`DB_MIGRATE_ON_START=false` explicitly in the server, bootstrap, and import
environment so they verify the schema even with external runtime resources.
Schema verification compares migration versions and checksums and reports a
modified applied migration when a checksum differs.
`extraVolumes` and `extraVolumeMounts` reach the server, migration Job and both
bootstrap/config-import hooks; built-in data/seed mounts are retained. The Helm
connection-test Pod uses a pinned BusyBox index (catalogued under
`k8s/stargate/VERSIONS.md` and `versions.json`), bounded resources and UID/GID 65534.
Migration pods use distinct labels and need their own egress
policy when the namespace denies traffic by default. Old replicas keep serving
during the migration, so schema changes must remain compatible with them.

`values-production.yaml` is a hardening overlay for `values-traefik.yaml`
(verified PostgreSQL/Redis TLS, super-admin MFA and step-up, admin allow-list,
migration Job, node spread, `maxUnavailable: 1`); `docs/production-checklist.md`
lists the remaining operator steps. Spread constraints without `labelSelector`
get the release's server pod selector. Chart tests: `k8s/stargate/tests/`.

Stargate exports OTLP and ships no backend-specific observability resources.
`docs/monitoring.md` defines the OpenTelemetry metric contract, recommended views
and an alert catalog. Operators implement dashboards and alert rules in their
infrastructure repository and configure the collector's destination.

### Feature Flags

```toml
default = []
edge    = ["sqlite", "memory"]
cluster = ["postgres", "redis"]
```

Compile-time backend selection, mutually exclusive. No runtime backend branching.

## OAuth/OIDC Provider

Admin-managed clients only (no dynamic registration).

Source layout:

- `crates/oidc`: pure provider logic (no Axum or DB driver dependency).
- `src/iam/oidc`: provider state on the selected store (authorization codes + PKCE check
  in `codes.rs`, refresh families in `refresh.rs`, parked requests and their consent/
  step-up stages in `interactions.rs`), the authorization request (`request.rs`).
- `src/api/oidc`: Axum bindings for provider endpoints and well-known metadata;
  `interactions.rs` there is the browser side (interaction cookie, hosted page URLs).
- `src/api/social`: Google/GitHub consumer login. Browsers start at
  `/oauth/{provider}/start?return_to=` (state bound to an HttpOnly `social_state` cookie,
  `Path=/oauth`), the callback `/oauth/{provider}` consumes the state atomically,
  reads the login generation and checks the user's MFA policy. If required it
  redirects to `/auth/login/mfa?challenge_id=...&return_to=...` without starting
  a session. The page replaces any pending challenge in the tab and removes
  `challenge_id` from the URL. A completed sign-in goes through the auth app's
  org picker to `return_to`. A failure goes back to login with `error=social_*`,
  `too_many_attempts` (429) or `server_error` (challenge startup failure).
  `return_to` must be a path or a URL on the issuer /
  `OAUTH_BASE_URL` / `AUTH_PUBLIC_BASE_URL` / `TRUSTED_ORIGINS` / `CORS_ORIGINS` origins or
  the one the request reached (else `400`, logged). `POST /oauth/state` states (API
  clients) get JSON tokens or the same `202` MFA challenge as `POST /account/login`.
- `src/api/admin/oauth_clients.rs`: client CRUD.

Endpoints:

- `/.well-known/oauth-authorization-server`, `/.well-known/openid-configuration`,
  `/.well-known/jwks.json`
- `GET`/`POST /oauth/authorize`
- `POST /oauth/login` (no-JS fallback of the hosted login; see below)
- `GET /oauth/interactions/{id}`, `POST /oauth/interactions/{id}/consent` (consent page API)
- `/oauth/token` (`Cache-Control: no-store`)
- `GET`/`POST /oauth/userinfo` (POST also accepts form `access_token`)
- `/oauth/introspect`, `/oauth/revoke`
- `GET`/`POST /oauth/logout` (`end_session_endpoint`), `POST /oauth/logout/confirm`
- `/admin/oauth/clients/*`

Provider login (one login UI, the hosted auth app):

- `/oauth/authorize` without a usable session parks the request under
  `{i:<id>}:authorize` (10 min) and redirects to
  `/auth/login?return_to=<issuer>/oauth/authorize?interaction={id}` (+ `login_hint`),
  setting the `oauth_interaction` cookie (`SameSite=Strict`, `Path=/oauth/login`).
- Authorization requests accept `ui_locales` (first supported `en`/`it` base
  language in preference order) and `color_scheme` (`light`/`dark`). Unknown
  hints are ignored. Parked requests retain them and an opaque `ui_flow`,
  forwarded as `flow` to the hosted login, consent and step-up pages. New
  authorization requests replace the flow ID. Parked requests are written as
  named MessagePack fields, so optional request parameters remain readable
  across mixed replicas. Discovery advertises `ui_locales_supported`.
- With JS the SPA signs in via `/account/login` and follows `return_to`; a session
  newer than the parked request satisfies `prompt=login` / `max_age`.
- If the parked request expired or was already completed, GET and POST
  `/oauth/authorize` respond with `303` to `/auth/login?error=interaction_expired`.
  The hydrated page asks the user to return to the application and try again.
- The `apps/auth` build prerenders the login, logout, and signed-out routes
  (`scripts/prerender.mjs`, `app/entry-server.tsx`) into `<route>.html`, served by
  `src/api/apps/auth.rs` (same list) for `/auth/<route>`; `app/main.tsx` hydrates them.
  The prerender also bundles `app/appearance-init.ts` as a hashed file under
  `assets/` and references it from every HTML entry, so the pages have no inline
  script and the CSP stays `script-src 'self'`.
  Keep the first render of hydrated routes free of URL/storage reads
  (`lib/hydration.ts` `useHydrated`).
- Without JS the form posts natively to `POST /oauth/login` (`src/api/oidc/login.rs`):
  password-only, redirects only; MFA / expired password -> `error=javascript_required`.
  The OIDC conformance suite's HtmlUnit browser uses this path.
- SPA `return_to` is restricted to in-app paths and the page/API origins (`safeReturnTo`).

Consent (`src/api/oidc/consent.rs`, SPA `app/routes/consent.tsx`, JS only):

- Clients without `attrs.first_party` or `attrs.skip_consent` need an active
  `oauth_consents` row covering the requested scopes/audience. Otherwise (or with
  `prompt=consent`) the request is re-parked with a `ConsentStage` bound to the
  signed-in user and the browser goes to `/auth/consent?interaction={id}`;
  `prompt=none` gets `consent_required`.
- The page reads `GET /oauth/interactions/{id}` and posts `{ approve }` to
  `/oauth/interactions/{id}/consent` (session cookie; other users' ids are `404`).
  Approval upserts the consent (scopes merged), marks the stage approved, and returns
  the resume URL; denial ends the request with `access_denied` to the client.
- A resumed stage skips the login checks for the same user only (they passed before
  parking) and satisfies `prompt=consent` once approved.
- `GET /account/consents` / `DELETE /account/consents/{client_id}` let users list and
  revoke. The refresh grant re-checks consent for clients that do not skip it and drops
  the family when it is gone; issued access tokens live until expiry.
- Writes take the user's `TrustedAuditContext` (actor `user`, application scope; the
  service rejects other users) and emit `oauth_consent.granted` / `.updated` / `.revoked`.

Logout (`src/api/oidc/logout.rs`, RP-Initiated Logout 1.0; `iam/oidc/backchannel_logout.rs`,
Back-Channel Logout 1.0):

- `/oauth/logout` takes `id_token_hint` (may be expired), `client_id`,
  `post_logout_redirect_uri` (exact match against the client's
  `post_logout_redirect_uris`), and `state`. Invalid hint, unregistered or client-less
  redirect, or unknown client -> `400`, no redirect, session kept. A cross-site `POST`
  (no `SameSite=Lax` session cookie) is bounced to the `GET` form.
- A hint naming the browser's current session (user and `sid`) ends it at once.
  Otherwise the request is parked (`{i:<id>}:logout`, 10 min, id in the
  `oauth_logout` cookie, `SameSite=Strict`, `Path=/oauth/logout`) and the user confirms
  on the prerendered `/auth/logout` page, whose form posts natively to
  `/oauth/logout/confirm` (`action=logout|cancel`). Then `post_logout_redirect_uri`
  (+`state`) or `/auth/signed-out`; the session cookie is cleared.
- Ending a session notifies each linked client with a `backchannel_logout_uri`: a
  `logout_token` (`typ: logout+jwt`, ID token key, `sub`, `aud`, `sid`, `events`, 2 min)
  posted in-process, best effort (5s timeout, 2 retries on network errors/5xx, none on
  4xx or destinations blocked by the outbound policy, no redirects, not persisted).
  RP-Initiated Logout waits up to 3s before redirecting.
  `OAUTH_CLIENT_CA_FILE` adds trusted roots. Expiring sessions are not announced.
- The Console logs out through `/oauth/logout` with its ID token; `admin bootstrap`
  registers the Console root (callback URI without `/auth/callback`) as its
  `post_logout_redirect_uri`.

Authorization request handling:

- For a new request, errors after the client and `redirect_uri` are verified are
  redirected with OAuth codes (`invalid_request`, `unsupported_response_type`, `unauthorized_client`,
  `invalid_scope`, `login_required`, `consent_required`, `interaction_required`,
  `request_not_supported`, `request_uri_not_supported`); before that, `400`.
- `response_mode`: `query` (default) or `form_post` (auto-submitting HTML form,
  `no-store`); errors and consent denial use it too, anything else is `invalid_request`
  in the query. A rejected request object answers in the `response_mode` / `state` it
  carries (`crates/oidc/src/request_object.rs`, read unverified).
- Unregistered scopes are dropped; `openid` is required. `max_age=0` = `prompt=login`.
- `id_token_hint` must verify (else `invalid_request`); a session of another user is
  `login_required` with `prompt=none` or after a resumed sign-in, else the login page
  prefilled with the hinted user's email.
- `acr_values` (`crates/oidc/src/authentication.rs`): two levels,
  `urn:stargate:acr:single-factor` / `urn:stargate:acr:multi-factor`, from the session's
  `amr`; the highest requested level the session reaches is issued, unknown values are
  ignored. If none is reached: park with a `StepUpStage` and send the browser to
  `/auth/step-up?interaction={id}` (JS only; email code via the session MFA API), or to
  the login page for an email-code-only session; `prompt=none` -> `interaction_required`;
  MFA unavailable (`email_mfa_available`) or a resumed email-code sign-in -> the actual level.
- A replayed authorization code revokes the access token and refresh family it issued.

Signing keys (`src/iam/auth/jwt_keyring.rs`, `crates/jwt/src/keyring.rs`):

- `.stargate/jwks/keys/<kid>/{private.pem,public.pem,alg}`; `JWT_KID` is the active
  key (signs). Every other dir is verification-only: published in the JWKS (active
  first) and accepted for tokens with its `kid`. Verification picks the key by `kid`
  and uses that key's algorithm; unknown `kid` is rejected. Private/public pairs are
  probe-checked at load; inactive keys need only `public.pem`.
- HMAC (`JWT_ALGORITHM=HS*`) without `JWT_SECRET` keeps its secret in
  `.stargate/jwks/secret.key`. It is generated once, written in full to a staging file
  and linked into place, so replicas starting together on a fresh keyring use the same
  secret and nobody reads a partial file; an existing secret is never replaced.
- First start generates `keys/<JWT_KID>/` (and `keys/<JWT_ID_TOKEN_KID>/`, RS256) only on
  a fresh keyring; afterwards a missing named key fails startup (no silent new keys).
  Each key is staged beside `keys/` and renamed into place, so nodes starting together
  on a shared fresh keyring load the first published key. `alg` is inferred from the public key when absent. Tokens without a known `kid` are
  rejected. `JWT_ALGORITHM` mismatch with the active key fails startup.
- Rotation: generate next key + restart (published), wait JWKS cache, set `JWT_KID`
  - restart, remove the old dir after `JWT_REFRESH_EXP`. HMAC (`HS*`) is single-key.
  Removing the old key also retires the device cookies it signed: those browsers
  return to the shared login limits until their next completed login. To keep
  that exemption, keep the old public key for the device cookie lifetime
  (30 days); the private key may go after `JWT_REFRESH_EXP`.
- ID tokens: `JWT_ID_TOKEN_KID` names an RS256 key (loaded with its private key,
  `JwtConfig::with_id_token_key`) that signs only ID tokens; discovery advertises
  `id_token_algorithm()`. Works with an EC or HMAC active key. Without it a non-RS256
  active key logs a warning and fails the Config OP discovery check (OIDC requires
  RS256). Rotate it with `jwt generate-key --id-token`, same steps.
- Helm: edge keeps the keyring on the PVC; cluster mounts one Secret per key (`jwt.keys`)
  read-only at `keys/<kid>/`, and `jwt.activeKid` / `jwt.idTokenKid` set `JWT_KID` /
  `JWT_ID_TOKEN_KID` (chart-managed). Cluster needs `jwt.activeKid` unless `JWT_ALGORITHM`
  is HMAC; rotation is one `helm upgrade` per step (`k8s/stargate/README.md`).

Grants: `client_credentials`, Authorization Code + PKCE (`S256`), `refresh_token`
with opaque rotating families.

Scopes/claims:

- `openid`: `sub`
- `email`: `email`, `email_verified` (in userinfo and the ID token)
- `profile`: `name`, `given_name`, `family_name`, `nickname`, `preferred_username`,
  `picture`, `locale`, `updated_at`
- `offline_access`: refresh tokens when the client allows `refresh_token`
- ID tokens carry no private `typ` / `sub_id` claims.
- ID tokens and OAuth access tokens carry `acr` and `amr`; introspection adds them with
  `auth_time`; codes and refresh families keep the grant's `Authentication`.

Provider state:

- SQL: `oauth_clients`, `oauth_consents`.
- Store: `{c:<code_hash>}:code` (pending/redeemed, TTL),
  `{f:<family_id>}:refresh` (CAS rotation), `{i:<id>}:authorize`,
  `{i:<id>}:logout`, `{a:<client_id>}:assertion:<jti_hash>` (assertion replay,
  until `exp`), and JWT `jti` revocations until expiry under
  `{s:<sid>}:revoked:<jti>` for tokens with a session, `{j:<jti>}:revoked`
  otherwise (`store::keys::session`).

Client notes:

- Client secrets are returned only on create/rotate and stored as hashes.
- Logout metadata are columns (`post_logout_redirect_uris`, same rules as
  `redirect_uris`; `backchannel_logout_uri`, absolute HTTPS or loopback HTTP, no
  fragment; `backchannel_logout_session_required`, informational since `sid` is always sent).
- `initiate_login_uri` (column, same URL rules as `backchannel_logout_uri`) is where
  Stargate sends a user once an invitation, a self-registration, or a password reset
  that began in that app completes (OpenID Connect Core 1.0 §4; `iam/oidc/continuation.rs`).
  Completions return `continueUrl` (`iss`, `login_hint`, optional `target_link_uri`) and
  `clientName`; the URL is built on the server and the hosted apps never read a
  destination from the query.
- Public clients use `token_endpoint_auth_method = none` and always need PKCE.
- Client authentication (`src/api/oidc/client_auth.rs`, token/introspect/revoke): one
  method per request, the registered one. `private_key_jwt` clients register exactly
  one of `jwks` (public RSA/EC keys only) or `jwks_uri` (columns) and have no secret.
  Assertions (`crates/oidc/src/client_assertion.rs`, `jwt::decode_with_jwk_set`):
  asymmetric algs, `iss = sub = client_id`, `aud` the issuer, the token endpoint or the
  called endpoint, `exp` <= 1h ahead, `jti` required and single-use. `jwks_uri` sets are
  cached 5 min and refetched on an unknown key at most every 10s (`iam/oidc/client_jwks.rs`).
- Confidential clients require PKCE unless `attrs.require_pkce = false`; a code
  issued without a challenge rejects a `code_verifier` (downgrade protection).
- Clients skip consent with `attrs.skip_consent` (consent page only) or
  `attrs.first_party` (also trusted for the admin OAuth grant and `/account/profile`);
  both accept only the boolean `true`; client attrs use snake_case. The consent page
  shows `logo_uri` / `client_uri` / `policy_uri` / `tos_uri` attrs when they are HTTP(S)
  URLs.
- Privileged token operations: `oauth:introspect` / `oauth:revoke` scopes or
  `attrs.can_introspect` / `attrs.can_revoke`.
- The session cookie is `SameSite=Lax` so `/oauth/authorize` sees sessions on
  cross-site redirects. Over HTTPS it is `__Host-jwt` (the browser enforces
  `Secure`, `Path=/`, and no `Domain`); plain HTTP uses `jwt`.
- The Console uses the reserved public client `stargate_console`, created by
  `admin bootstrap`.

Conformance: Config OP, Basic OP, Form Post OP, RP-Initiated Logout OP, and Back-Channel
Logout OP plans, plus the comprehensive `oidcc-test-plan` with `private_key_jwt`, run in
`.github/workflows/oidc-conformance.yml` (builds `apps/auth` too). `op-setup.sh` writes
`op.json` (Basic, Form Post, RP-Initiated), `--backchannel` and `--private-key-jwt`
configs (`client-jwk.mjs` keys); only the back-channel client registers a
`backchannel_logout_uri`, since an unexpected back-channel post fails the RP-Initiated
tests. The suite is served with a test-CA certificate that Stargate trusts
(`OAUTH_CLIENT_CA_FILE`). Expected warnings/skips/failures are in `.github/oidc-conformance/`;
the runner fails on expected results no module produced, so the comprehensive plan has its
own `private-key-jwt-expected-failures.json` (adds `oidcc-server-rotate-keys`, which needs a
live key rotation).
Docs: `docs/oauth-oidc-provider-guide.md`, `docs/oidc-conformance.md`.

## OTP, Passwordless Login, and MFA

Source layout:

- `crates/otp`: HOTP (RFC 4226), TOTP (RFC 6238), Base32, provisioning URIs,
  short-lived message OTP records for email/SMS.
- `src/iam/otp`: policy evaluation, challenge persistence, verification, delivery,
  throttling, service flows. Workflow changes go here. `settings.rs` reads and validates
  the `MFA_*` / `EMAIL_OTP_*` variables once at startup (`otp_settings()`; strict values,
  `sms`/`totp` rejected); `EMAIL_OTP_PEPPER` is required when MFA is mandatory for someone
  (`MFA_MODE=required`, `MFA_REQUIRED_FOR_SUPER_ADMIN=true` in optional mode,
  `MFA_ADMIN_STEP_UP_REQUIRED=true`), else a startup warning if users can opt in.
- `src/api/account/otp`: thin Axum/OpenAPI bindings.

Account endpoints:

- `POST /account/login/otp/email` - start passwordless email OTP (generic response for unknown
  users; the existing account's challenge is stored and sent after the response).
- `PUT /account/login/otp/email` - verify and issue a session when MFA policy allows passwordless.
  Both need `PASSWORDLESS_LOGIN_ENABLED=true` (default off: `404 feature.disabled`); turning
  it on needs `EMAIL_OTP_PEPPER` and stops startup with `MFA_MODE=required`.
- `PUT /account/login/mfa/challenges/{challenge_id}` - complete login MFA.
- `GET /account/mfa/methods` - effective MFA policy/methods.
- `POST /account/mfa/challenges` - authenticated challenge (email only).
- `PUT /account/mfa/challenges/{challenge_id}` - verify and store a step-up marker; also
  adds the factor to the session (`amr`), which the OIDC step-up relies on.

Login behavior:

- `POST /account/login` verifies the password first; if MFA is required it returns
  `202` with `mfaRequired`, `challengeId`, method, expiry, TTL, max attempts.
- Google and GitHub sign-in use the same `maybe_start_login_mfa` and per-user
  limits. `PendingMfaLogin` carries the first factor and login generation.
  Only password challenges check password expiry, remember the client network
  and renew the device cookie on completion. Social challenges use
  `start_user_session` with `fed otp mfa`. For Google sign-in with Gmail,
  the same account controls the inbox that receives the second factor.
- Passwordless email OTP is disabled when MFA is required (no single-factor downgrade).

MFA policy:

- `MFA_MODE`: `off`, `optional`, `required`. In `optional`, users opt in with
  `users.attrs.mfa.enabled = true`; super-admins need MFA when
  `MFA_REQUIRED_FOR_SUPER_ADMIN=true`.
- User attrs: `{ "mfa": { "enabled": true, "methods": ["email"], "preferredMethod": "email" } }`.
- `MFA_ADMIN_STEP_UP_REQUIRED=true`: super-admin user sessions need an `admin`
  step-up marker before admin grants (admin API keys unaffected). TTL `MFA_STEP_UP_TTL_SECS`.

OTP state keys follow the schema in `docs/redis-keys.md`: passwordless and
pending-login challenges under `{otp:<challenge_id>}`, the authenticated challenge
under `{u:<user_id>}:mfa:<challenge_id>`, the step-up marker under
`{s:<sid>}:mfa:<purpose>`, and request throttling under `{ip:<net>}:otp-request`
and `{otp:<subject hash>}:requests:<net>` for passwordless login and under
`{u:<user_id>}:otp-request` for login MFA and step-up (`<net>`: the client
network). MFA codes share one budget per user across networks: 10 codes every
5 minutes, charged by both flows. Passwordless codes keep 30 per client network
and 5 per subject and network.

Delivery: `smtp::Smtp` on `spawn_blocking`; the passwordless challenge
(`{otp:<id>}:passwordless`) and its delivery are backgrounded against
enumeration timing, and a failed challenge write is logged without the address.
`SMTP_TLS` selects `starttls` (default, required
STARTTLS), `implicit` (SMTPS), or `none` (local relays only; rejected at
startup with credentials). Only email OTP is wired; TOTP/HOTP and SMS exist as
primitives only.

Per-recipient email throttle (`src/iam/email_throttle.rs`): unauthenticated flows
that email an address from the request body (`POST /account/credentials`,
`POST /signup`, `POST /account/login/otp/email`) charge
`{em:<sha256(lowercased, trimmed address)>}:email:<flow>` before any
account lookup, so denials look the same for unknown addresses. Limits per hour:
5 for password reset and signup, 10 for passwordless OTP; flows have separate
buckets. Over-limit requests are not counted (the window does not slide under a
flood) and get `429 email.recipient_rate_limited` with `Retry-After: 3600`.
Admin invitations (`iam::user::invitation::send_email`) skip this throttle.

## Passwords

Argon2id with tunable params and optional pepper (hash upgrades on login), global
password policy from `PASSWORD_POLICY_*` with per-org override in
`organizations.attrs.password_policy`, history in `credential_history`.
Guide: `docs/password-policies-guide.md`. Process-wide `PASSWORD_HASH_CONCURRENCY`
(default available CPUs, positive integer) bounds all Argon2 work. Foreground
hash/verify/history admission waits at most 5s and returns `503 iam.overloaded`
(`Retry-After: 10`) without recording a failed login. Background rehash never
waits: it skips when busy and retries on a later login. The blocking closure owns
its permit even after client cancellation. Startup precomputes the dummy hash.
Metrics: `stargate.iam.password_hashing.active` and `.rejections`, with rejection
attribute `stargate.operation=verify|hash|history|rehash_skipped`.

Password reset and expired-password completion consume the pending request before
writing the new password and revoke all of the user's login sessions, forgetting
every address recognized by the login guard. Linked OAuth
refresh families are rejected and removed when used after the session ends.
Every password reset/change (including expired-password completion) advances the
login generation through `revoke_all_sessions` after writing the credential and
before reading the index. A login that checked the previous password, including a
pending MFA login, cannot restore a session or recognized network after the revocation.
An expired-password login rechecks the credential timestamp and the login generation
before and after issuing its change-password token, deletes the request and fails as
invalid credentials if either changed. A reset deletes the pending request again after
committing the new credential; a crash or a store error between that commit and
the second deletion is the only remaining window.
Generation reads and confirmation fail closed with `503 auth.state_unavailable`.
Signup completion JWTs require the `signup` purpose type; untyped tokens are
rejected. Emailed signup-verification and password-reset links carry a 256-bit
opaque token instead (`iam::user::link_token`), and only its SHA-256 is stored,
so the URL stays short and a resend replaces the previous link. Each credential
token lasts one hour; the signup completion JWT carries its own `jti`.

Forgot password (`POST /account/credentials`): always `200 password.reset_requested`,
whether or not an account uses the address (only exact email matches get a link,
never nickname/phone). Issuing the pending request
(`{pr:<token hash>}:password-reset`, 1h, plus the address's current token hash
under `{em:<email hash>}:password-reset`) and SMTP delivery run after the
response (`tokio::spawn`, then `spawn_blocking`), so neither response time nor a
store failure on those keys reveals the account; failures are only logged and
the address can ask again. A new request issues a new token and ends the
previous link, bounded by the per-recipient throttle.
`GET /account/credentials` with the token in `Authorization: Bearer` verifies it
without consuming it; `PUT` consumes the request before writing the credential.

Account creation (`SIGNUP_MODE`, `src/conf/features.rs`; administrators can always use
`POST /admin/users`):

- `open`: self-registration (`POST /signup`) and accounts created by a first social
  sign-in, limited to `SIGNUP_ALLOWED_DOMAINS` when set (exact domains; rejected with
  other modes; `403 signup.domain_not_allowed`).
- `invite` (default): admin invitations only; `POST /signup` is `404 feature.disabled`,
  and social sign-in works for existing accounts only (`403 social.account_not_provisioned`).
- `closed`: no invitations either; the invitation admin routes and `GET`/`PUT /signup`
  are `404 feature.disabled`.
- Admin invitations are durable rows (`user_invitations`), not pending signups. An
  address with an invitation that has not expired gets `409`; an expired one is
  replaced. A row keeps the profile, the initial membership, the app continuation
  (`client_id` / `target_link_uri`), its author, and a seven-day `expires_at`; the
  status (`pending` / `expired`) is derived from that deadline. `GET
  /admin/users/invitations` lists them with keyset pagination and status and
  `organizationId` filters, `POST /admin/users/invitations/{id}/resend` replaces the
  token and renews the deadline, and `DELETE /admin/users/invitations/{id}` revokes it.
  `/admin/users/organizations/{org_id}/invitations/{id}` (`DELETE`, `POST .../resend`)
  does the same only for that organization's invitations: the check runs on the locked
  row, and any other invitation answers like a missing one. The emailed link
  carries a 256-bit opaque token (43 base64url characters, `iam::user::link_token`);
  only its SHA-256 is stored. `GET /signup` exchanges the token for a completion JWT
  that names that hash in `sid`, and completion compares it with the stored one under
  the row lock, so a resend ends the previous link and any signup page already opened
  from it. The row and its `user_invitation.*` control-plane audit event commit
  together; a failed delivery removes the row and closes `user_invitation.created`
  with `user_invitation.revoked` (`reason: delivery_failed`). Completion creates the
  user, its credential and membership, deletes the row, and appends `user.created`,
  the membership event and `user_invitation.completed` in one transaction.
  Creating an account through another flow removes any pending or expired invitation
  for its canonical email and appends `user_invitation.revoked` (`reason: user_created`)
  with the creation's actor and scope in the same transaction. `GET /signup` checks
  SQL first so an invitation can be opened while the state store is unavailable.
- Self-service signups stay in the state store (`{v:<token hash>}:verification`,
  plus the address's current token hash under
  `{em:<email hash>}:verification-lookup`): they complete only while the mode is
  still `open` and the domain still allowed (`api::signup::ensure_self_service`),
  so a stricter mode applies to signups under way.

Signup (`POST /signup`, `open` only): always `200 signup.requested` for a valid address
(`400 request.invalid` otherwise). After the response a new address has its
verification link stored and sent, a pending signup gets a new link that ends
the previous one, and an existing account gets a `SignupAccountExists`
sign-in reminder, so neither the response, its timing, nor a store failure on
the signup keys reveals the account; write failures are only logged. Admin
invitations keep their `409` conflicts and wait for delivery; a failure removes
the row.

Continuations: invitations accept `clientId` (the client must exist, be enabled, and
register `initiate_login_uri`, else `400 signup.invitation_client_invalid`) and an
optional `targetLinkUri` (absolute HTTPS, only with `clientId`). `POST /signup` and
`POST /account/credentials` accept `interactionId`, the parked authorization request
the app derived from its `return_to`; the pending signup or reset keeps the client, so
the emailed link works in another tab and after the interaction expires. A
self-service signup or reset follows the app of its newest link and renews the
pending request with it; an invitation keeps the app stored in its row, whichever
administrator chose it. Missing or expired interactions mean no continuation, never
an error.

SMTP sender and recipient addresses reject non-ASCII whitespace and control
characters. Signup reports these addresses as `400 request.invalid`.
A quoted local part in `SMTP_FROM` is preserved.

Emails: templates come from `apps/mail/emails/*.tsx`; `npm run export` renders
`<template>.<locale>.html` and `subjects.json` into `.stargate/transactional`
for every supported locale (`en`, `it`). Templates and subjects are localized;
the server validates that every template and subject exists for every locale at
startup. Delivery locale order is the account's `users.attrs.locale`, the
request's `Accept-Language` for new addresses, then `DEFAULT_LOCALE` (default
`en`). Action URLs are built by the server
(`src/web/links.rs`: `signup_url`, `change_password_url`, `login_url`, based on
`AUTH_PUBLIC_BASE_URL`, else the public base URL plus the auth app base path) and
rendered as `{{link}}`; `{{name}}`, `{{code}}`, and `{{minutes}}` are the other
supported placeholders.

## Database Schema (migrations/)

Tables: `organizations`, `users`, `super_admins`, `credentials`, `credential_history`,
`api_keys`, `admin_keys`, `service_accounts`, `oauth_clients`, `oauth_consents`,
`user_invitations` (durable admin invitations: canonical email unique, SHA-256 of
the opaque link token, seven-day deadline, derived status),
`user_organizations`, `user_api_keys`, `service_account_api_keys`, `outbox_events`,
`config_documents` (append-only gateway configuration and ACE policy versions),
`store_cleanup` (durable post-SQL security cleanup),
`quota_config` (last activated gateway document version),
`quota_definitions` (active fingerprints and the version from which each can
reserve), and `quota_usage`
(durable calendar-window quota balance; replicas reserve batches
with one conditional upsert; balances of deleted subjects and organizations are
pruned in batches every ten minutes).
The initial migration per backend (`migrations/{postgres,sqlite}/..._init_schema.sql`)
creates the complete initial schema. After a release, published migrations are
immutable: never edit or squash them. Every schema change must be a new forward
migration. Local databases created before the initial schema was consolidated
must be recreated, because sqlx rejects a modified applied migration checksum.

Queries in `crates/db` list the columns they read, never a star projection, so a
migration that adds a column does not break the cached statements of running
replicas. Each row type keeps its list in `COLUMNS` beside its struct
(`crates/db/src/ent`); the rule and the steps to add a column are in
`docs/development_rules.md`, "Queries name their columns".

On SQLite, `users`, `organizations`, `service_accounts`, `oauth_clients` and
`api_keys` each have an external-content FTS5 trigram index named
`<table>_search`, keyed by the table's implicit `rowid` and maintained by
insert/update/delete triggers. A migration that rebuilds one of these tables
must recreate all three triggers and run
`INSERT INTO <table>_search(<table>_search) VALUES ('rebuild')`
to realign the index with the rebuilt table's rowids.

User identity (`crates/db/src/ent/user.rs`, enforced by the users repository on
every insert/update):

- `email` and `nickname` are stored canonical (trimmed, lowercased:
  `canonical_email` / `canonical_nickname`) and looked up the same way, so one
  mailbox or handle is one account whatever the casing. Both columns are
  `VARCHAR(254)` on both backends. An address is at most 254 octets
  (`MAX_EMAIL_LEN`, RFC 5321 §4.5.3.1.3); the nickname limit (`MAX_NICKNAME_LEN`)
  matches because its default is the email. Every write checks the lengths
  because SQLite ignores `VARCHAR` lengths.
- `nickname_is_valid`: a nickname is non-empty, at most 254 octets, and may
  contain `@` only when it equals the account's own email (the default
  nickname), so no account can take another person's address as its handle. A
  nickname that mirrored the email follows it when the email changes
  (`update_user`).
- `display_name_is_valid`: `given_name` and `family_name` reject every control
  character (`char::is_control`), U+2028/U+2029, and the invisible characters
  that reorder or hide text: the bidirectional embeddings and overrides
  (U+202A–U+202E), the bidirectional isolates (U+2066–U+2069), the zero-width
  space (U+200B), the word joiner (U+2060), and the byte-order mark (U+FEFF).
  ZWNJ, ZWJ (U+200C, U+200D) and the direction marks LRM, RLM and ALM
  (U+200E, U+200F, U+061C) stay allowed. The users repository enforces the rule
  on every insert and update. Social sign-in strips those characters from
  provider names instead of refusing the sign-in (`clean_display_name`; a name
  left empty becomes absent).
- `iam::user::emails::ensure_email_address` validates an address with
  `smtp::is_valid_address` against its canonical form and answers
  `400 request.invalid`: `POST /admin/users`, `PUT`/`PATCH /admin/users/{id}`,
  `POST /admin/users/invitations` and `POST /signup` call it before any read or
  write that depends on the address; `admin bootstrap` stops with a clear error.
  Signup completion uses the address already validated when the pending signup
  was created; social sign-in validates the provider-verified email with the
  same rule before any account read or write and refuses it with
  `403 social.email_invalid`. Names are pre-checked with
  `iam::user::names::ensure_names_valid` (same `400`), so the repository
  invariant never surfaces as a server error.
- Login (`get_user_by_login`) dispatches by shape: an identifier with `@` matches
  emails only, anything else nicknames only. Phone numbers are unverified profile
  data and never log in.
- Flows keyed by an address (signup, invitations, forgot/reset, passwordless,
  social login) use `get_user_by_email`; session flows (profile, refresh) use
  `sub_id`. API writes pre-check with
  `iam::user::nicknames::ensure_nickname_available` (`400 user.nickname_invalid`,
  `409 user.nickname_already_exists`).
- Social sign-in creates accounts only with `SIGNUP_MODE=open` (see "Passwords").
- Social sign-in matches and creates accounts by an email the provider verified, else
  `403 social.email_unverified`: GitHub's primary verified email from `/user/emails`
  (scope `user:email`), Google's `userinfo` email with `verified_email` (scope `email`,
  bearer access token). An address that is not deliverable or exceeds the column
  answers `403 social.email_invalid` before any account read. `crates/idp`:
  `GitHubUser` / `GoogleUser`.
- A first GitHub sign-in takes the GitHub username as nickname, or the first free of
  `<login>_2` ... `_9`, then `<login>_<random>`, then the email
  (`iam::user::nicknames::available_nickname`; GitHub usernames have no `_`). A nickname
  taken between the check and the insert is retried (`src/api/social/github.rs`).
  Store keys derived from emails use the canonical form too.

IDs are ULIDs stored as text. `outbox_events` holds the immutable JSON payload,
`seq`, optional `operation_id`, `created_at`, and nullable `published_at`, with
the same logical columns on PostgreSQL and SQLite.

## Key Env Vars

| Var                                                                                    | Default                                | Purpose                                                                                                                             |
| -------------------------------------------------------------------------------------- | -------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| `CONFIG_PATH`                                                                          | `.stargate`                            | Gateway/policy seed directory (read-only in the chart)                                                                              |
| `CONFIG_FILENAME`                                                                      | `config.yaml`                          | Gateway seed filename, used only when its database document is absent                                                               |
| `DATA_PATH`                                                                            | `.stargate`                            | Writable edge directory for `sqlite.db` and `memory.bin`; keep it distinct from a read-only `CONFIG_PATH` (for example `CONFIG_PATH=/etc/stargate` and `DATA_PATH=/var/lib/stargate`) |
| `CONFIG_SYNC_INTERVAL_SECS`                                                            | 30                                     | Gateway/policy reconciliation interval in both profiles (integer >= 1); validated at startup                                        |
| `PORT`                                                                                 | 5050                                   | Port of the implicit listener; stops startup with `LISTENERS`                                                                        |
| `MAX_CONNECTIONS`                                                                      | 1024                                   | Concurrent connections of the implicit listener; stops startup with `LISTENERS`                                                     |
| `MAX_HEADER_SIZE`                                                                      | 32768                                  | Request header block: HTTP/1 read buffer and HTTP/2 decoded list; 8192–4294967295 bytes; over-limit answers `431`                    |
| `MAX_HEADERS`                                                                          | 100                                    | HTTP/1 request header field count; over-limit answers `431`                                                                          |
| `MAX_IAM_BODY_SIZE`                                                                    | 2097152                                | Largest IAM JSON body; over-limit answers `413 request.payload_too_large`; OAuth form bodies keep their protocol error; the gateway has its own replay limits |
| `LISTENERS` / `LISTENER_<NAME>_*`                                                      | -                                      | Named listeners: `_ADDRESS` and `_PLANES` required, `_TLS` on except management, `_MAX_CONNECTIONS` 1024, `_TRUSTED_PROXIES` none, `_IPV6_PREFIX` 64; needs `JWT_ISSUER` (see "Listeners") |
| `STARGATE_RUNTIME_PROFILE`                                                             | -                                      | `edge` or `cluster` (validated against the build)                                                                                   |
| `JWT_ALGORITHM`                                                                        | active key / `RS256`                   | Must match the active key when set; picks the first generated key                                                                   |
| `JWT_SECRET`                                                                           | -                                      | HMAC key for HS* algorithms                                                                                                         |
| `JWT_ISSUER`                                                                           | `http://localhost:$PORT`               | JWT and OAuth/OIDC issuer                                                                                                           |
| `JWT_KID`                                                                              | `stargate-current`                     | Active signing key (`.stargate/jwks/keys/<kid>/`)                                                                                   |
| `JWT_ID_TOKEN_KID`                                                                     | -                                      | Optional RS256 key that signs ID tokens (EC or HMAC active key)                                                                     |
| `JWT_ACCESS_EXP` / `JWT_REFRESH_EXP`                                                   | 1h / 1d                                | Token TTLs                                                                                                                          |
| `OAUTH_BASE_URL`                                                                       | issuer                                 | Public base URL (`conf::public_base_url`): provider endpoints, email links, OpenAPI `servers`                                       |
| `IAM_HOSTS`                                                                            | all hosts                              | Comma-separated IAM hostnames, case-insensitive, without schemes, ports, paths, or wildcards; must include the public base URL host |
| `JWKS_CACHE_MAX_AGE_SECS`                                                              | 300                                    | JWKS cache max-age                                                                                                                  |
| `OAUTH_CLIENT_ALLOWED_IPS` | empty | Comma-separated exact IP exceptions to the public-unicast policy for client JWKS and back-channel logout; invalid entries stop startup |
| `OAUTH_CLIENT_CA_FILE`                                                                 | -                                      | PEM roots trusted (with the system ones) for OAuth client endpoints (back-channel logout, `jwks_uri`); read and validated at startup |
| `INTERNAL_CONTEXT_*`                                                                   | see `.env.example`                     | Internal-context issuer, kid, key/JWKS paths, TTL, skew, signing workers/queue                                                      |
| `POSTGRES_ENDPOINT`                                                                    | localhost:5432                         | Cluster DB endpoint: host, host:port, [ipv6], or [ipv6]:port; invalid endpoints stop startup                                        |
| `POSTGRES_USERNAME` / `_PASSWORD` / `_DATABASE`                                        | root / root / stargate                 | PostgreSQL fields passed directly to sqlx; no URL encoding                                                                          |
| `POSTGRES_SSLMODE`                                                                     | prefer                                 | disable, prefer, require, verify-ca, or verify-full; other values stop startup                                                      |
| `POSTGRES_SSLROOTCERT`                                                                 | -                                      | Private root CA PEM path for PostgreSQL TLS                                                                                         |
| `POSTGRES_CREATE_DATABASE`                                                             | true                                   | true/false; false skips maintenance DB access and CREATE DATABASE                                                                   |
| `DB_POOL_MAX`                                                                          | 20                                     | Positive maximum connections in each SQL pool; invalid values stop startup                                                                                                |
| `DB_MIGRATE_ON_START`                                                                  | true                                   | true/false; false checks the schema without migrating; run `stargate db migrate` separately                                         |
| `REDIS_MODE` | standalone | `standalone`, `cluster` or `sentinel`; other values fail startup |
| `REDIS_SENTINEL_URLS` / `_MASTER` | - | Required Sentinel seed URLs and monitored service name in sentinel mode |
| `REDIS_SENTINEL_USERNAME` / `_PASSWORD` / `_CA_FILE` | - | Separate Sentinel credentials and private TLS roots; CA requires rediss:// seeds |
| `REDIS_URL` | redis://localhost:6379 | One endpoint, or comma-separated seed URLs in cluster mode; `rediss://` verifies TLS |
| `REDIS_CONNECT_TIMEOUT_MS` | 250 | Positive milliseconds for each connection opening (TCP/TLS/authentication) and the entire Sentinel poll; request budgets also apply |
| `REDIS_KEY_PREFIX` | empty | Literal prefix before the `stargate:v1:` schema root, including limiter Lua keys; braces are rejected; excludes audit stream names. Coordinate changes across replicas (`docs/redis-keys.md`). |
| `REDIS_POOL_SIZE` | 4 | Positive connections per Redis pool; invalid values stop startup |
| `REDIS_USERNAME` / `REDIS_PASSWORD`                                                    | -                                      | Optional ACL credentials, passed without URL encoding; cannot be combined with URL credentials                                      |
| `REDIS_SECURITY_TIMEOUT_MS` | 1000 | Positive total Redis time for request security state, including ingress wait |
| `REDIS_WAIT_REPLICAS` | 0 | Number of replicas to acknowledge security writes. Zero disables WAIT |
| `REDIS_WAIT_TIMEOUT_MS` | 250 | Positive milliseconds to wait for replica acknowledgments |
| `REDIS_WAIT_FAIL_ON_TIMEOUT` | true | Return `503` on replication shortfall. With false, warn and return success |
| `REDIS_CA_FILE`                                                                        | -                                      | Private CA PEM roots for `rediss://`; replace public roots                                                                          |
| `STORE_MAX_MEMORY_MB`                                                                  | 256                                    | In-memory store limit in MiB (`edge`); positive integer, invalid values stop startup. A full store evicts nothing and refuses new entries except revocations |
| `RUST_LOG`                                                                             | -                                      | Tracing/log filter directives                                                                                                       |
| `LOG_FORMAT`                                                                           | pretty (debug), json (release)         | Console format: json, compact, or pretty; invalid values stop logging initialization                                                |
| `LOG_CONSOLE_ENABLED`                                                                  | true                                   | Log to stdout; stays enabled if both sinks are disabled                                                                             |
| `LOG_FILE_ENABLED`                                                                     | false                                  | Enable optional JSON log files                                                                                                      |
| `LOG_DIR`                                                                              | .stargate/logs                         | Directory used only when file logging is enabled                                                                                    |
| `OTEL_RESOURCE_ATTRIBUTES` | SDK environment attributes | Comma-separated resource attributes; optional explicit `service.instance.id`, otherwise a per-process ULID. Chart-managed from pod identity. |
| `POD_NAME` / `POD_NAMESPACE` | downward API (chart) | Used by Kubernetes to expand the chart-managed telemetry resource attributes. |
| `OTEL_ENABLED`                                                                         | auto                                   | OTLP export; on when an endpoint is set                                                                                             |
| `OTEL_EXPORTER_OTLP_ENDPOINT` / `_PROTOCOL`                                            | - / grpc                               | OTLP target (per-signal overrides exist)                                                                                            |
| `AUDIT_RELAY_ENABLED`                                                                  | true                                   | Run the outbox relay (cluster)                                                                                                      |
| `AUDIT_RELAY_BATCH` / `AUDIT_RELAY_INTERVAL_MS`                                        | 256 / 1000                             | Relay batch size / idle poll                                                                                                        |
| `AUDIT_REDIS_STREAM`                                                                   | audit.raw                              | Redis stream for raw audit events                                                                                                   |
| `AUDIT_STREAM_MAXLEN`                                                                  | 100000                                 | Stream capacity target (protected trimming with groups; 0 = unbounded)                                                                                       |
| `AUDIT_STREAM_CONSUMER_GROUPS` | empty | Distinct comma-separated consumer groups; protect unacknowledged stream entries |
| `AUDIT_ACK_STREAM` | empty | Enables archive acknowledgements. The stream must end in `.stargate` and differ from the raw stream |
| `AUDIT_ACK_GROUP` | stargate-relay | Relay consumer group on the acknowledgement stream |
| `AUDIT_ACK_TIMEOUT_SECS` | 900 | Positive first wait for an archive outcome |
| `AUDIT_ACK_BACKOFF_MAX_SECS` | 21600 | Maximum wait between sends, at least the timeout |
| `AUDIT_REPUBLISH_BATCH` | 100 | Positive republication batch size per replica and relay interval |
| `AUDIT_PUBLISH_MAX_ATTEMPTS` | 10 | Positive maximum total sends per outbox row |
| `AUDIT_OUTBOX_RETENTION` | 30d | Duration or `none`. Counts from a successful archive outcome when enabled, or publication otherwise |
| `TLS_ENABLED`, `TLS_CERT`, `TLS_KEY`                                                   | false                                  | TLS of the implicit listener (`TLS_ENABLED` stops startup with `LISTENERS`); the certificate is shared. With listener TLS off, an `https://` public base URL still marks the deployment HTTPS |
| `TRUSTED_PROXIES`                                                                      | -                                      | Implicit listener's proxy sources; refused with `LISTENERS` (use `LISTENER_<NAME>_TRUSTED_PROXIES`)                                  |
| `IPV6_PREFIX`                                                                          | 64                                     | IPv6 prefix (48–128) the implicit listener's per-address limits count; refused with `LISTENERS` (use `LISTENER_<NAME>_IPV6_PREFIX`) |
| `CORS_ORIGINS`                                                                         | -                                      | Allowed CORS origins (or `*` alone); the Console origin is additionally admitted on `/oauth/token`, `/oauth/revoke`, `GET /i18n/{locale}`, and `GET`/`PUT /account/profile`; invalid entries stop startup |
| `TRUSTED_ORIGINS`                                                                      | -                                      | Trusted browser origins for sensitive IAM endpoints (no wildcard); the public URL and `AUTH_PUBLIC_BASE_URL` origins are always trusted; invalid entries stop startup |
| `GEOIP_DB_PATH`                                                                        | -                                      | MaxMind GeoLite2                                                                                                                    |
| `SERVER_DRAIN_DELAY_SECS`                                                              | 5                                      | Readiness-off delay before listeners close                                                                                          |
| `SERVER_SHUTDOWN_TIMEOUT_SECS`                                                         | 25                                     | Connection drain deadline                                                                                                           |
| `AUTH_APP_DIR` / `AUTH_APP_BASE_PATH`                                                  | `.stargate/apps/auth` / `/auth`        | Hosted auth app files and mount (empty or `/` = default)                                                                            |
| `AUTH_PUBLIC_BASE_URL`                                                                 | -                                      | Public auth app URL when hosted elsewhere                                                                                           |
| `CONSOLE_APP_DIR` / `CONSOLE_APP_BASE_PATH`                                            | `.stargate/apps/console` / `/stargate` | Console files and mount (empty or `/` = default)                                                                                    |
| `SIGNUP_MODE` / `SIGNUP_ALLOWED_DOMAINS`                                               | invite / -                             | Who may create accounts (`open`, `invite`, `closed`); domains for `open`                                                            |
| `PASSWORDLESS_LOGIN_ENABLED`                                                           | false                                  | Passwordless email-code login (needs `EMAIL_OTP_PEPPER`; not with `MFA_MODE=required`)                                              |
| `CONSOLE_ENABLED`                                                                      | true                                   | Serve the Console app (`false`: its path answers `404 feature.disabled`)                                                            |
| `CONSOLE_OAUTH_CLIENT_ID`                                                              | stargate_console                       | Reserved Console OAuth client                                                                                                       |
| `CONSOLE_OAUTH_REDIRECT_URI`, `CONSOLE_PUBLIC_URL`                                     | derived                                | Console callback / public origin: derives the callback, the `post_logout_redirect_uri`, and the origin admitted by identity CORS on token, revocation, the message catalog, and the profile |
| `EMAIL_OTP_PEPPER`, `EMAIL_OTP_LENGTH`, `EMAIL_OTP_TTL_SECS`, `EMAIL_OTP_MAX_ATTEMPTS` | -, 6, 300, 5                           | Email OTP                                                                                                                           |
| `MFA_MODE`                                                                             | optional                               | `off`, `optional`, `required`                                                                                                       |
| `MFA_METHODS` / `MFA_DEFAULT_METHOD` / `MFA_EMAIL_ENABLED`                             | email / email / true                   | MFA methods                                                                                                                         |
| `MFA_REQUIRED_FOR_SUPER_ADMIN`                                                         | false                                  | MFA for super-admins in `optional` mode                                                                                             |
| `MFA_ADMIN_STEP_UP_REQUIRED` / `MFA_STEP_UP_TTL_SECS`                                  | false / 300                            | Admin step-up                                                                                                                       |
| `PASSWORD_POLICY_*`                                                                    | see `.env.example`                     | Global password policy                                                                                                              |
| `ARGON2_MEMORY_KIB` / `_ITERATIONS` / `_PARALLELISM`                                   | 19456 / 2 / 1                          | Argon2id cost                                                                                                                       |
| `PASSWORD_HASH_CONCURRENCY` | available CPUs (at least 1) | Positive process-wide Argon2 concurrency; invalid values stop startup |
| `PASSWORD_PEPPER`                                                                      | -                                      | Optional Argon2 secret                                                                                                              |
| `SMTP_*` (incl. `SMTP_TLS`), `GOOGLE_OAUTH_*`, `GITHUB_OAUTH_*`           | -                                      | Email delivery (`SMTP_TLS=starttls` default), social login                                                                              |
| `DEFAULT_LOCALE`                                                                       | `en`                                   | Outgoing email and invitation default language; `en` or `it`                                                                         |

Full list: `.env.example`.

## Build & Run

There is no default profile: `edge` and `cluster` are mutually exclusive, so
exactly one must be selected on every build/run. Bare `cargo run` fails with a
"must be built with one backend" error by design.

```bash
# Dev (edge/sqlite)
cargo run --features edge

# Release
cargo build --release --features edge
cargo build --release --features cluster

# Docker (also builds console, auth, mail apps)
docker build --build-arg STARGATE_PROFILE=edge -t stargate:edge .
docker build --build-arg STARGATE_PROFILE=cluster -t stargate:cluster .

# Hosted auth app (writes .stargate/apps/auth, including the prerendered login.html)
cd apps/auth && npm ci && npm run build
```

Dependency versions live in `[workspace.dependencies]` in the root `Cargo.toml`.
Member manifests inherit them with `{ workspace = true }` and only add `features`,
`optional`, or `default-features`; bump a version in that one place. Backends must
stay feature-gated per crate (`memory`/`redis`, `sqlite`/`postgres`), so a
`redis` or `sqlx` dependency in a leaf crate is `optional` and enabled by that
crate's backend feature.

SQLite temporarily patches the released `sqlx-sqlite 0.9.0` driver through
`vendor/sqlx-sqlite` to permit `libsqlite3-sys >=0.39.1` (bundled SQLite 3.54.1,
RUSTSEC-2026-0459). Rust sources are unchanged. Details, integrity pins and the
removal condition are in `vendor/README.md`, `VERSIONS.md` and `versions.json`.
Keep the vendor directory available in Docker planner/cook/build stages.

### CI Workflows

GitHub Actions checks pull requests; a merge to `main` starts no CI run, so the
checks on a pull request updated with `main` cover the tree the squash merge
creates.

| Workflow | Runs |
|:--|:--|
| `ci.yml` | Every pull request, weekly on `main` (Monday at 03:43 UTC), and as the reusable test job of `release.yml` (tags and manual release runs). |
| `oidc-conformance.yml` | Every pull request and manual dispatch. The suite runs only when the changes match `.github/paths/oidc-conformance.txt`; otherwise the required `OIDC conformance` summary job reports success. |
| `redis-failures.yml` | Every pull request and manual dispatch. The suites run only when the changes match `.github/paths/redis-failures.txt`; otherwise the required `Redis suites` summary job reports success. |
| `browser-forms.yml` | Every pull request and manual dispatch. Headless Chromium drives the hosted auth app's native forms only when the changes match `.github/paths/browser-forms.txt`; otherwise the `Browser forms` summary job reports success. See `.github/browser-forms/README.md`. |
| `dependency-audit.yml` | Daily at 04:17 UTC and manual dispatch: `cargo audit` and `.github/scripts/check-npm-audit.py` for `apps/auth`, `apps/console` and `apps/mail`. |
| `release.yml` | Tags `v*.*.*` and manual dispatch. |

Rust and npm audits run on every pull request, independently of application
lint and build checks. Their required `Dependency audits` summary enforces the
results only when paths match `.github/paths/dependency-audit.txt`: Cargo and npm
manifests or lockfiles, `.cargo/audit.toml`, and
`.github/npm-audit-exceptions.toml`. On other pull requests audit failures remain
visible and informational; application lint and build checks stay required.
Weekly and release runs always enforce the audits.

## CLI

```bash
# First super-admin + reserved Console OAuth client (idempotent)
cargo run --features edge -- admin bootstrap \
  --email admin@example.com --generate-password \
  --name "Admin User" --nickname admin \
  --oauth-redirect-uri https://identity.example.com/stargate/auth/callback

# List, back up or import exact database document content (both profiles)
cargo run --features edge -- config versions --kind gateway --limit 20
cargo run --features edge -- config export --kind gateway --version 41 --output gateway-v41.yaml
cargo run --features edge -- config export --kind gateway --output gateway-backup.yaml
cargo run --features edge -- config export --kind policies --output policies-backup
cargo run --features edge -- config import --kind gateway --file gateway.yaml
cargo run --features edge -- config import --kind policies --file policies

# Recover retained audit events after a delivery loss (cluster only)
cargo run --features cluster -- audit republish \
  --published-since 2026-12-01T10:00:00Z --published-until 2026-12-01T12:00:00Z --dry-run
cargo run --features cluster -- audit republish --ids-file missing-ids.txt

# Export reconciliation IDs, one per line (both profiles; published + archived by default)
cargo run --features cluster -- audit export-ids --output expected-ids.txt
cargo run --features cluster -- audit export-ids --status archived --output archived-ids.txt

# Next JWT signing key in .stargate/jwks/keys/<kid>/;
# --id-token creates the RS256 key for JWT_ID_TOKEN_KID
cargo run --features edge -- jwt generate-key --kid stargate-2026-11

# Internal-context signing key + public JWKS (refuses to overwrite)
cargo run --features edge -- internal-context generate-key \
  --output-dir .stargate/internal-context --kid stargate-internal-current
```

Bootstrap flags: `--password`, `--password-stdin`, `--generate-password`,
`--oauth-client-id`, `--oauth-redirect-uri`. `jwt` and `internal-context` commands
need no database. Configuration commands require the database, keep stdout free of
banners/logs, and validate syntax/compilation without local TLS or signer material.
`config versions` lists metadata newest first and marks the database's active version;
`config export --version N` retrieves that exact historical document. Export/import
restores earlier content by appending a new audited version; capacity changes still
require restart. Database history does not replace external backups.
Imports preserve the submitted text, retry a revision conflict once, and write an
atomic `cli_import` system audit event for changed content. Runtime replicas do full
preparation before activation. The Helm ConfigMap is a seed by default; cluster-only
`gatewayConfig.importOnUpgrade` imports both documents on install/upgrade and replaces
Console edits. Edge imports use `kubectl exec` in the existing pod. Docs: `docs/cli.md`.

Audit commands also keep stdout free of banners/logs. `audit republish` selects
by latest publication window or validated IDs, always skips pending rows, and
resets delivery state with an atomic `audit_outbox.republished` system event
(criteria/counts, no ID list); `--dry-run` only counts. Edge rejects republication.
`audit export-ids` reads creation windows and repeatable status filters in sequence
pages of 1,000, without payloads. Dates are RFC 3339; lower bounds include the
instant and upper bounds exclude it. See `docs/cli.md` and the recovery section
of `docs/audit-events.md`.

## API Overview

- `GET /livez` (process liveness), `GET /readyz` (initialized, not draining, SQL up).
  Redis does not gate readiness. Traffic limits fail open by default on store
  errors/timeouts; public routes, static pages, JWKS and SQL-verified admin keys
  remain usable. `/admin/health` returns `200` with healthy SQL even when Redis is
  unhealthy and exposes `limits.storeDegraded`. Login guard, OTP/email throttles,
  sessions/JWT revocation and OAuth state remain fail-closed. See `docs/health-probes.md`.
- `GET /docs` (OpenAPI JSON for the receiving listener’s planes; served with identity/admin), `GET /docs/errors` (error catalog), `GET /i18n/{locale}` (`en`, `it`)
- `/.well-known/*`: OAuth/OIDC metadata, JWKS, `stargate-context-jwks.json`
- `/account/*`: login, logout, profile, refresh, credentials, organizations, consents, OTP/MFA,
  `features` (public: available sign-in options)
- `GET /account/profile` reads the signed-in user's profile; `PUT /account/profile`
  saves their preferred language (`locale`, `en` or `it`) without writing or emitting
  audit events when unchanged. Both accept native session tokens or access tokens
  from an enabled first-party OAuth client, with an active session belonging to
  the same user. Third-party OAuth clients must use scoped `/oauth/userinfo`.
  Locale saves use a dedicated database method that checks the actor and merges
  only `attrs.locale` into the locked current row. Its `user.updated` audit event
  has source `account` and snapshots containing only the locale.
- `/oauth/*`: provider endpoints; `/oauth/state`, `/oauth/github`, `/oauth/google`: social login
- `/signup/*`: registration + email verification
- `/admin/*`: users (+ invitations: `GET` list with derived status, `POST .../{id}/resend`,
  `DELETE .../{id}`; `404` with `SIGNUP_MODE=closed`), orgs, API/admin keys, OAuth clients,
  service accounts,
  config, access-control rules, sessions, outbox events, `me`, `overview`, `health`.
  The searchable users, organizations, service accounts, OAuth clients and API keys
  collections accept `limit`, `q` and an opaque `cursor`, returning `data`, `limit`
  and `nextCursor`. They seek in descending `(created_at, primary key)` order,
  without offsets or a total-count query. API-key owner filters and the users'
  `organizationId` filter combine with `q`. The members of one organization
  (`GET /admin/users/organizations/{org_id}`) keep `offset` and `total`, with the
  same `q` as the users.
  PostgreSQL uses `pg_trgm` in the `public` schema and per-column GIN indexes;
  SQLite uses trigger-maintained FTS5 trigram indexes as candidates for the
  authoritative literal LIKE filter. Searches shorter than three characters
  still work but cannot narrow candidates through trigrams. Guide: `docs/admin-search.md`.
  Admin credentials come only from `Authorization: Bearer` or `x-api-key`, including
  admin privileges on `/oauth/introspect` and `/oauth/revoke`. Session cookies and
  query parameters grant no admin privileges on any of these routes. Every admin
  endpoint documents `503 auth.state_unavailable` with `Retry-After: 10`.
  Admin keys optionally restrict `allowedListeners` (null: every listener); authorization
  checks the receiving connection's listener before granting privileges, including on
  OAuth introspection/revocation. A listener rejection responds exactly like an unknown
  or revoked admin key (admin: `401 auth.token_invalid`; OAuth: its existing invalid-credential
  response, headers included). Only server logs distinguish it, by key ID and listener name,
  never the secret. Super-admins manage permissions and listener restrictions
  together with `PUT /admin/admin-keys/{id}`.
  Super-admin users bypass capability checks; admin keys need exact `<resource>:<action>`
  permissions (`src/api/admin/authorization.rs`).
  Capabilities never permit mutations of super-admin accounts: profile/attrs,
  memberships, sessions and owned API keys require a super-admin principal.
  Updating/deleting an organization containing a super-admin is protected too,
  because policies, memberships and sessions would affect that account.
  OAuth clients with `attrs.first_party` (trusted for admin access) or
  `attrs.skip_consent` (consent page only) can only be created or mutated by
  super-admins, including adding or removing those attrs.
  Super-admins keep self/other-super-admin edits; deleting a super-admin remains
  forbidden to everyone. User API keys authenticate gateway API-key subjects,
  never an admin user, even when owned by a super-admin. Guide: `docs/admin-keys.md`.
- `/auth/*` (hosted auth app), `/stargate/*` (console), everything else: gateway fallback.

`IAM_HOSTS` optionally restricts every IAM route above (including docs and hosted
apps) to exact hostnames. Unset or empty preserves IAM routes on every host.
Entries are validated once at startup, compared in lowercase without the request
port, and must include the host of `conf::public_base_url()` (`OAUTH_BASE_URL`, else
the issuer). Schemes, ports, paths, and wildcards in entries stop startup.

`api::listener_router(planes, lifecycle, hosts)` composes the router a listener
serves from the planes it declares (`api::plane::PlaneSet`): management (`/livez`,
`/readyz`), identity (well-known metadata, OIDC, accounts, sign-up, social
sign-in, the hosted auth app, docs, i18n, the internal-context JWKS), admin
(`/admin/*` and the Console), and the gateway. `api::server_router` is the same
composition with every plane, for tests. Probes are mounted on every host,
including pod IPs and hostless requests, and only on a listener that declares
the management plane. `dispatch::HostDispatch` sends allowed
hosts through the IAM planes and their per-plane ingress limit; the gateway is their
fallback only when the listener serves it. Other hosts and hostless requests go
directly to the gateway when `IAM_HOSTS` is configured, where the gateway ingress
limit still applies. IAM trims the trailing slash for its own routes. The gateway
restores it before canonicalizing the path and forwards the canonical result
after rewrites. The upstream owns preflights and content encoding.
Listeners without the admin plane reserve `/admin` and the configured Console
base path (including their descendants) on IAM hosts with `404`, even with a
catch-all gateway router. On every listener, a path on an IAM host that becomes
one of these only after decoding receives `404` too. This check treats `%2F` as
a separator. A literal path that the admin plane does not match follows gateway
routing. Other hosts keep gateway routing. Identity and admin listeners serve
`/docs` for their own planes only.
IAM APIs never authenticate session/access tokens from query parameters. Signup
verification (`GET /signup`) and password-reset verification
(`GET /account/credentials`) take the opaque link token in `Authorization:
Bearer`; the auth app extracts it from the emailed page URL before making that
API call.
OAuth/OIDC protocol parameters such as `code`, `state`, and `id_token_hint` retain
their specified transport; UserInfo POST still accepts form `access_token`.

The origin guard is active by default on sensitive account and signup routes, social state,
OIDC login/consent, interaction reads and logout confirmation. It has two
variants. On the routes whose credential comes from `get_token` (profile, logout,
authenticated MFA, organization switch, consents, organizations) a request carrying
`Authorization` skips it: the header is the credential, is not exposed to
CSRF, and is never replaced by the cookie, even when it is malformed. Every
other guarded route (login, OTP/MFA login, password reset, refresh token,
sign-up, social state, `/oauth/login`, interaction reads, consent, logout
confirmation) keeps the full check even with `Authorization`, because the
header authenticates nothing there. The guard trusts the public base URL's
origin and the `AUTH_PUBLIC_BASE_URL` origin plus explicit `TRUSTED_ORIGINS`;
neither request Host nor CORS adds trust. An untrusted/opaque/duplicate Origin
is rejected; without Origin, `Sec-Fetch-Site: same-site|cross-site` is rejected
too. Requests without either header remain usable by non-browser clients;
OPTIONS passes to CORS. OIDC `/oauth/authorize` and `/oauth/logout` retain
cross-origin browser entry for their specified RP flows. The server warns at startup when `IAM_HOSTS` is empty and a
gateway router can match without a positive host constraint.
`main.rs` adds security headers and tracing to every listener's router.

IAM limits (`src/api/middleware/rate_limit.rs`): every IAM route charges the same
`ingress.limit` as the gateway to its own plane's bucket for the client network,
`{ip:<net>}:ingress:identity` or `:ingress:admin` (`/docs`: identity, else admin),
before credentials are read (`429 iam.ingress_rate_limit_exceeded`), so a gateway
flood never spends a client's sign-in allowance. Authenticated
`/admin/*` principals then charge their own `default` bucket, keyed
`{admin:user:<id>}:requests` / `{admin:key:<id>}:requests` in
`extract_admin_authorization`
(`429 iam.rate_limit_exceeded`, scope `subject`), so one admin key cannot throttle
the console or other keys behind the same IP. `ingress.on_store_error` governs both IAM checks: store errors/timeouts pass
without allowance headers by default; `deny` returns `503 iam.limiter_unavailable`
with `Retry-After: 10`. Invalid limit configuration remains `500`.
Password verification reserves an attempt atomically in each applicable bucket
(`iam/auth/login_guard.rs`): per client network, per account and network, and per
account across networks. JSON and OAuth form logins precheck the network bucket
before querying the user without a signed, unexpired device cookie. A signed, unexpired cookie defers the complete check until after
SQL, so a recognized browser can use its own allowance on a blocked network;
foreign-account and superseded-generation entries still use the shared limits.
The precheck charges nothing; the atomic reservation remains authoritative.
A valid password refunds its own reservations. The
account-wide bucket uses bounded progressive backoff. A completed password login
(JSON, OAuth form or MFA completion) recognizes the server-resolved account/network
pair for 30 days, so a rotated IPv6 privacy address in the same /64 stays
recognized. This skips only the account-wide pause; for an attempt without a
valid device cookie, the per-network and account/network limits still apply.
A password reset or expired-password completion, and any revocation of every
session, deletes the account's recognized networks, so none stays exempt from
the account-wide pause.

A browser that already completed a password login for the account presents a
signed device cookie (`iam/auth/device_cookie.rs`, `web::cookies`): a JWT of up
to eight `{ user, browser, login generation }` entries, renewed at the same
point and for the same 30 days, `HttpOnly`, `SameSite=Strict`, and `__Host-` on
HTTPS. Its attempts charge only the browser's own fixed window
(`{dev:<device_id>}:login-attempts`, five failures every five minutes) instead
of the network budget and the account pause, so colleagues behind one address
do not block each other. Once that window is spent the browser takes the shared
limits until the window ends. A missing, expired, unsigned, foreign-account or
superseded-generation cookie follows the shared limits, with no different
answer. The gateway strips the device cookie from upstream requests and, on IAM
hosts, from upstream `Set-Cookie` responses, exactly like the session cookie.
See "Password login guard" in `docs/config-v1.md` for defaults and retry behavior.
OTP flows have their own throttles.

## Error Response Format

JSON body plus `x-request-id` header:

```json
{
  "message": "User not found",
  "code": "user.not_found",
  "type": "not_found",
  "link": "https://docs.stargate.dev/errors/user.not_found",
  "params": { "id": "01J..." }
}
```

`code` is the stable contract and i18n key (definitions in `src/err/types.rs`);
`message` is the English fallback; `params` are interpolation values; `type` is a
broad category, not for application logic; `link` base is `DOCS_URL`. OAuth
endpoints use the RFC 6749 `{ "error", "error_description" }` envelope
(`OAuthErrorResponse`, `OAuthResult`, and the `oauth_*` constructors in
`src/err/oauth.rs`).

Statuses in use: 400, 401, 403, 404, 405, 408, 409, 413, 415, 429, 500, 502, 503, 504.

## Rate Limit Response Headers

`x-ratelimit-limit`, `x-ratelimit-remaining`, `x-ratelimit-scope`, `x-quota-limit`,
`x-quota-remaining`, `x-quota-scope`, `retry-after`. Scope is `subject`, `org`, `ip`,
or `ingress`. `429` `retry-after` is whole seconds rounded up (missing duration
-> 60); `503` uses 10. Shared helpers: `ingress_key` in `src/gate/limits.rs`,
`limited_response` and `insert_limit_headers` in `src/web/limits.rs`.

## Graceful Shutdown

SIGTERM/SIGINT -> readiness off -> wait `SERVER_DRAIN_DELAY_SECS` -> gateway admission
closes and active work is cancelled (WebSockets send Close `1001`, `gateway shutting down`,
to both peers in parallel) -> every listener stops accepting and its connections drain
(`SERVER_SHUTDOWN_TIMEOUT_SECS`) -> tracked mirror/WebSocket tasks drain -> stop configuration synchronization -> stop store cleanup worker -> stop
audit relay -> save in-memory store -> flush telemetry.

WebSocket Close exchanges have a fixed 5s limit, shortened by the remaining server
shutdown budget, and retain admission until they finish. Idle expiry sends `1001`
with `idle timeout` (`request timeout` for an explicit router deadline); backend
loss sends `1011` (`upstream connection lost`) to the client, not `1014`, which
tungstenite rejects; client loss sends `1001` to the backend. Received Close
frames are forwarded unchanged. Closing runs outside the cancelled execution
guard; unresponsive peers log at debug level.

## Frontend (apps/)

`apps/` holds the TypeScript frontends, separate from the Rust binary:

- `console`: super-admin console (users, orgs, API/admin keys, OAuth clients,
  service accounts, sessions, audit outbox, gateway config, access-control
  policies). Reference implementation of the layering below. Served at `/stargate`.
- `auth`: hosted login / auth-flow UI (password login, passwordless email OTP,
  login MFA, reset/change password, signup request and completion, organization
  choice, OIDC consent and step-up, logout confirmation and signed-out pages). Same
  stack and layering. Served at `/auth`; its login, logout, and signed-out routes are
  prerendered and hydrated (see "Provider login"), other routes are client-rendered
  from `index.html`. The layout loads `GET /account/features` after hydration (store
  `features`, null before, so prerendered markup still matches): the login page shows
  the passwordless link, "Continue with Google/GitHub" for the configured providers
  (`lib/env.ts` `socialSignInUrl`), and, in `open` signup mode, a sign-up link; `/signup` without a
  token is the request form (`signup-request.tsx`), or explains that accounts come from
  an administrator.
  `lib/preferences.ts` resolves presentation preferences: a manual choice in
  the current tab's flow, the URL hint, a saved manual preference, then the
  browser. `stargate.auth.appearance` in sessionStorage keeps flow hints and
  overrides plus the initial `return_to`. A login without `flow` continues
  it when `return_to` matches, or when it has an error without a destination;
  different flows, destinations and credential links start anew.
  `stargate.auth.language` and `mantine-color-scheme-value` in
  localStorage keep only manual preferences. The external initializer sets the
  theme before paint; the store initializes language after hydration. The
  Console passes its language and resolved theme to every hosted login and
  authorization request. Auth messages store catalog references, and
  `i18n/form.ts` translates validation keys at render time, so visible feedback
  follows language changes.
  Signup and password-reset completions show "Continue to <app>" from the server's
  `continueUrl`; the app sends `interactionId` (read from the `return_to` query,
  `lib/auth-flow.ts` `getInteractionId`) when the flow began in a client, and never
  reads a destination from the query.
- `mail`: transactional email templates (`react-email`), rendered at build time
  for every supported locale with localized subjects. A build-time template
  project, **not** a runtime SPA; it does not follow the layering below.

Stack (console/auth): React 19, Vite, TypeScript, Mantine v9
(`@mantine/core|form|hooks|notifications`), Zustand v5, react-router v7, axios,
react-icons (console also `@tanstack/react-table`). Path alias `@/*` maps to
the app root (`@/services`, `@/store`, `@/components`, `@/i18n`, `@/lib`). The
Console embeds no deployment URLs: before its first call it reads
`<CONSOLE_APP_BASE_PATH>/config.json` (served `no-cache` by
`src/api/apps/console.rs`), which publishes the issuer, the hosted auth app
URL, the Console OAuth client ID, and its callback from `OAUTH_BASE_URL` /
`AUTH_PUBLIC_BASE_URL` / `CONSOLE_PUBLIC_URL` / `CONSOLE_OAUTH_*`. The
identity-plane calls (OAuth endpoints, `/i18n`, `/account/profile`) use that
issuer, so they stay on the issuer while `/admin` is called on the origin that
served the Console; one image serves a single-origin and a split-origin
deployment. While the Console is enabled, an invalid `CONSOLE_OAUTH_CLIENT_ID`
or a callback that is neither HTTPS nor loopback HTTP (also when derived) stops
startup; use an HTTPS `CONSOLE_PUBLIC_URL` or `CONSOLE_ENABLED=false`. The auth
app keeps its build-time `VITE_API_URL` (empty = same origin). The Console
keeps the access token only in memory; the refresh token
and the ID token live in the tab's `sessionStorage`, and a reload renews the
access token with the refresh token. The server answers both apps
with a Content-Security-Policy limited to their own and API origins, plus
`Referrer-Policy: strict-origin` (paths and queries never leave the origin),
`Permissions-Policy` and `Cross-Origin-Opener-Policy: same-origin`. The auth
app's policy leaves `form-action` unrestricted because its native forms are
followed by redirects to relying-party origins; the Console keeps `form-action`
limited to its own origins. HTML is `no-cache` and the hashed files under
`assets/` are cached as immutable; precompressed variants add
`Vary: Accept-Encoding`. The auth build bundles the presentation initializer as
an external `assets/` file, so its pages need no inline script.

Commands (inside `apps/console` or `apps/auth`): `npm run dev`, `npm run build`,
`npm run lint` (oxlint), `npm run format` (prettier). The auth build also runs
`scripts/prerender.mjs`.

The console home uses `/admin/me` as its authentication probe so a dependency
outage does not block the shell. It polls `/admin/health` separately and loads
`/admin/overview` plus recent outbox events for the dashboard. Its "Sign-in options"
panel shows the server's `features` (signup mode, passwordless, social providers);
the Users page reads them too and offers invitations unless the signup mode is
`closed`.

### Layered Architecture

Strict, **one-way** data flow; each layer depends only on the layer to its right:

```
components/          app/routes/ (pages)      store/                services/
(agnostic UI)   <-   (render + wiring)   <-   (state + actions)  <-  (raw API)
```

- Only `store/` imports `services/`.
- Only `app/routes/` (pages) import `store/`.
- `components/` import **neither** the store nor services; they are driven by props.
- DTOs in `services/types.ts` are the shared contract imported by every layer.

Keep each concern in exactly one layer: data shaping, the loading/error
lifecycle, notifications, and "what happens next" live in the store; pages only
wire; components only render.

#### 1. `services/`: raw API (no React, no state)

- `http.ts`: the `Http` class over axios. `authRequest<T>()` attaches bearer auth
  with proactive/reactive refresh via `TokenManager`; `request<T>()` is for
  unauthenticated calls. Every call returns `Response<T> = { data, error?, message?,
status?, headers? }`; HTTP/error outcomes are captured, never thrown.
- `api.ts`: `AdminApiService`, thin endpoint methods (`getOrganizations`,
  `createOrganization`, ...) returning `Response<T>`.
- `index.ts`: lazy `services.admin` getter wiring `Http` + `TokenManager` +
  `AdminApiService` from runtime config; tokens persist through `lib/oauth.ts`.
- `types.ts`: request/response DTOs. `token-manager.ts`, `jwt.ts`: token helpers.

#### 2. `store/`: Zustand state + actions (the only caller of services)

- `index.ts`: one store, `create()` + `devtools`; `initialState` holds each entity
  as a `StoreItem`.
- `types.ts`: `State` and `Actions` interfaces (the store contract).
- `item.ts`: `StoreItem<Data>` wraps async slices as `{ data, meta, status, message }`
  with `setLoading()` / `setError(msg)` / `setSuccess(data)` and
  `isLoading()` / `isError()` / `isSuccess()` / `isIdle()`.
- `settings.ts`: localStorage prefs (theme, language). `accessor.ts`: dot-path helpers.

Actions follow one shape: flip the item to loading, call the service, branch on
the envelope; mutations also notify and re-fetch:

```ts
createOrganization: async (organization) => {
  const organizations = get().organizations;
  set({ organizations: organizations.setLoading() });

  const { error, message } = await Service.admin.createOrganization(organization);
  if (error) {
    set({ organizations: organizations.setError(message) });
    showNotification({ type: "error", title: "Error", message });
    return;
  }

  showNotification({ type: "success", title: "Success", message: "Organization created successfully" });
  get().getOrganizations();
},
```

#### 3. `app/routes/`: pages (render + action wiring)

- `app.tsx`: the `createBrowserRouter` table (auth: `route-objects.tsx`, shared
  with the prerender).
- A page pulls state + actions from `useStore()`, loads on mount, keeps only
  local UI state, and composes components, passing actions as callbacks. Labels
  come from `useTranslations()` (`@/i18n`).
- Gateway object forms never rebuild the object they edit. Each one reads its
  values, validates them and lists the fields it writes; `gateway/form-edits.ts`
  merges only what changed into the original, so a field or value the form does
  not know survives an edit. Changing a type (`kind`, a limit's `strategy`)
  replaces the object. List rows and typed objects carry an `identity`, which
  finds their original even after a match condition moves to another group. An
  undefined field is unset, and `null` switches a field off. A plain string is
  written as it is; `typedText` is for text whose surrounding spaces mean nothing.
- Page-specific files stay co-located and unshared: `columns.tsx`,
  `*-panel.tsx` (`@mantine/form` forms that build the DTO inside `EntityPanel`),
  `options.ts` / `*-utils.ts`.

#### 4. `components/`: agnostic, reusable UI

- Barrel `components/index.ts` (`Shell`, `Page`, `Panel`, `Table`, `EntityPanel`,
  `CodeBox`, `AsyncSearchSelect`, `RevisionConflictDialog`, `showNotification`,
  `useConfirmModal`, ...).
- Console pages are a `Page` (title, description, badges, actions) holding `Panel`
  surfaces (optional title, toolbar, actions); tables and editors go inside a panel.
  The look comes from `app/theme.ts` (Mantine theme) and the `--app-*` variables in
  `app/globals.css`. Control sizes, spacing and font sizes are set only there;
  pages reuse the theme and variables instead of adding local density overrides.
  The sidebar groups and their labels are declared in
  `app/routes/layout.tsx`.
- `EntityPanel` owns the form, compact header, scrolling body, tabs and fixed
  action footer. Create and edit share one panel and one Save; a successful save
  keeps it open. Destructive confirmations and one-time secrets stay inside it.
  `dirty` guards closing an unsaved draft. Escape closes the form or returns from
  a confirmation; a one-time secret ignores Escape and outside clicks until its
  explicit Close. Cmd/Ctrl+Enter submits. Attribute editors use a `flush` tab.
  Pages pass fields and callbacks, never a nested form.
- Props/children only; no store, services, or domain-type imports. A component
  that needs `@/store` or `@/services` belongs in `app/routes/`.

Example (add a field to Organizations): extend the DTO in `services/types.ts`;
`services/api.ts` only changes if the endpoint does; adjust store types/actions
only if the signature is new; add the form field in
`app/routes/organizations/organization-panel.tsx`; touch `components/` only for
a new reusable primitive.

The local screenshot tool (`.github/browser-forms/console-screenshots/run.mjs`)
starts an isolated edge server, seeds demo data through the admin API and signs
in through OAuth. After building the binary, Console, auth app and email
templates, run it from the repository root to capture every view in light and
dark at desktop and phone widths. `--output` chooses the artifact directory;
`--view` selects exact view names. Its README lists the prerequisites and
options. Keep page definitions in `views/` aligned with panel and tab changes.
Compare before/after images and inspect `report.json` for horizontal overflow,
browser errors and failed requests; authentication diagnostics are separate.

## Current Notes

- Request ID: ULID per request, `x-request-id`, also in audit events.
- ACE decision caches are version-aware and invalidated on policy change.
- GeoIP (MaxMind GeoLite2-City) is available but not a v1 route matcher.
- The ingress allowance (code default `LimitSpec::ingress_default`; a `gate` test
  keeps the quickstart and chart seeds equal to it; doc examples match) is burst 600,
  `replenish_1_per: 5ms` (200/s) per client network and plane: a flood defense
  sized for an office of 500 people behind one address, not a per-user share,
  which the subject limits provide. An anonymous request on a route without a
  `rate_limit` policy charges no other network limit, so ingress alone bounds it.
  Password attempts and passwordless codes keep
  fixed per-network limits. Calculation and recomputation: `docs/sizing.md`,
  "Per-network limits".
- `stargate.limits.store_errors` counts traffic limit failures by bounded `stargate.point`
  and `stargate.outcome` attributes. Each point logs warn on degradation (at most once per 60s)
  and a paired info on successful recovery; the window persists across reloads.
  Backend causes are logged at debug. State uses named fields and exhaustive
  point selection rather than enum-position array indexing.
- OTLP resources identify each replica with `service.instance.id`, preserving
  explicit resource attributes and defaulting to a stable ULID per process.
- Application-owned metric attributes use the `stargate.` namespace (`point`,
  `outcome`, `router`, `service`, `kind`, `phase`, `path`). RPC status uses stable
  `rpc.status_code` with canonical gRPC status names. Resource attributes use
  `stargate.profile`, `stargate.database_backend` and `stargate.state_backend`.
- Telemetry follows OpenTelemetry HTTP semantic conventions: server operations
  use matched routes, no query strings are recorded, and unknown methods become
  `_OTHER` in attributes. `http.server.request.duration` and custom duration
  histograms use seconds with explicit buckets. `docs/monitoring.md` defines
  metrics, attributes, aggregation and a backend-neutral alert catalog.
- SQL pool gauges sample the initialized pool; upstream gauges read the current
  snapshot and never advance circuit state. Metric attributes are bounded;
  URLs and request identities stay out of metric dimensions.
- All Redis and in-memory state keys are built in `store::keys` as
  `stargate:v1:{<entity>}:<name>`; scripts declare their keys and batch
  operations split by tag. `docs/redis-keys.md` is the operator and developer
  reference; the Redis CI job runs the single-instance and 3+3 cluster suites
  plus the per-path round-trip caps.
- `stargate.store.redis.commands` and `stargate.store.redis.commands_per_request`
  attribute gateway store work to the pipeline path that issued it
  (`stargate.path=anonymous`, `api_key`, `session`, `oauth`, `rate_limit`,
  `quota`). Counting lives in `crates/store` (`observe`, one task-local scope per
  stage): each request sent to Redis counts once (a command, a script call or a
  whole pipeline), not the commands a Lua script issues internally.
- Gateway performance workloads are opt-in (`src/gate/performance/`,
  `src/gate/tests/paths.rs`, `benches/scripts/`).

Cluster workload measurements and connection/memory calculations are in
`docs/sizing.md`; the external driver is `benches/scripts/benchmark_cluster.mjs`.
