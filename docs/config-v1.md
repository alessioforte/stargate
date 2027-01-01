# Stargate Config v1

Gateway configuration documents use the explicit v1 schema:

```yaml
schema: stargate/v1
```

Every supplied YAML document and admin JSON submission must explicitly contain
`schema: stargate/v1`. Missing and unsupported identifiers are rejected; there is
no compatibility parser or automatic conversion. Startup, activation, and admin writes compile the candidate and
prepare its HTTP/TLS transports and internal-context signer requirements first.
Invalid reloads leave the previous routes and transports active. Invalid admin
submissions are not saved, and invalid initial preparation stops startup before
readiness.

This is the first gateway configuration format, not an application release
version. Signed internal-context and other independently versioned contracts
retain their own version identifiers.

Gateway configuration activates as one runtime snapshot containing the compiled
graph, balancers, limiter, prepared HTTP clients, and a configuration version.
Each request pins it before authentication and uses it for routing, policy
checks, planning, every primary/failover attempt, and all mirrors. Reloads apply
to new requests; existing requests, streaming response bodies, and WebSocket
tasks retain their generation. A successful activation starts the new health
probes and retires the old probe tasks. Failed preparation changes neither the
active snapshot/version nor its probes.

The IAM ingress middleware also pins a snapshot for downstream handlers.
Admin overview reports its graph counts and `configVersion` together. The
independent ACE policy engine/revision pair is loaded once per request; policy
document updates change that revision without changing `configVersion`.

GCRA limits require a nonzero `max_burst` and a positive, representable
`replenish_1_per`. The combined duration/burst must fit the supported timestamp
range. Liveness probe intervals default to `5s`; explicitly configured zero,
malformed, or unrepresentable intervals are rejected before activation. These
errors also reject admin saves.

## Database, Seed Files, and Admin Updates

The database is the source of truth for gateway configuration and ACE policies.
Startup reads the latest version of each kind from `config_documents`. Only when
that kind has no database document does it read its seed file:

- Gateway: `CONFIG_PATH/CONFIG_FILENAME` (default `.stargate/config.yaml`). A missing
  seed fails startup with `no gateway configuration in the database and no seed file at <path>`.
- Policies: `CONFIG_PATH/policies`, or an empty document when the file is absent.

Each seed is saved once with `source: seed` and an audit event. Concurrent replicas
use the winning database document. Existing database documents ignore seed changes;
invalid active documents fail startup. The server never creates or writes these files,
and file changes do not trigger reloads. Seed files can be mounted read-only.

`GET /admin/configurations` returns `{ revision, version, updatedAt, updatedBy,
config }`. `?format=yaml` returns the exact stored YAML. Both responses include the
quoted revision in `ETag`. `PUT` takes `{ revision, config }` and rejects stale
revisions with `409 configuration.revision_conflict`. Unknown envelope fields are
rejected. The candidate's graph, transports, and signer requirements are prepared
before persistence. An accepted update appends a version and a safe audit event
in one transaction; identical content appends neither. Document contents never
appear in audit snapshots.

The update response includes the saved document and `activation: applied` after
publishing on the receiving replica. An identical save whose revision is already
active returns `applied` without replacing the generation or restarting probes;
a replica that is behind still activates the document. A change to process
capacity budgets is saved with `activation: restart_required`. The replica
continues to use its existing routing and quota definitions until it restarts.
Saving the document leaves durable quota reservation permissions in place.
If that restart-required save adds, removes, or changes durable quota definitions
relative to the receiving replica's active runtime, the response also includes
`durableQuotaWarning: { quotas: ["daily"], message: "..." }`. The names are sorted;
the field is absent for applied saves and when durable definitions are unchanged.
The server logs the affected names and the same warning. The Console shows a
persistent, localized warning recommending that all replicas restart together.

The first replica to start with the saved document activates its durable quota
definitions. This can happen during **scale-up**, after a **crash**, or at the
start of a **rolling restart**. Replicas still using a retired definition can
spend their already reserved units, but new batch reservations for that quota
return `503 gateway.limiter_unavailable` until those replicas restart. Unchanged
quotas remain available. Restart all replicas together when changing both process
capacity and durable quota definitions to avoid this mixed-definition interval.

The Console preserves the draft on a revision conflict and offers Reload or
Overwrite using the latest document revision. It warns when a restart
is required. Restart always uses the latest database document.

Changes apply immediately to the receiving replica. In cluster deployments each
new document version sends a transactional PostgreSQL `stargate_config` notification
with payload `<kind>:<revision>`. Other replicas compare active revisions, read the
latest changed documents, and activate them within seconds when notifications arrive.
The synchronizer also checks after listener reconnections and every
`CONFIG_SYNC_INTERVAL_SECS` (default `30`, integer >= 1). This periodic pass recovers
changes whose notifications were missed. Invalid or unrepresentable interval settings
fail startup. Edge runs the same periodic reconciliation without a PostgreSQL listener,
so imports from another process sharing the SQLite file activate on the next tick.

A replica whose transports or signer requirements cannot prepare the document keeps
its prior snapshot. It logs the failure once for that revision and retries on the next
periodic pass; duplicate notifications do not cause repeated preparation failures.
Capacity changes log a restart-required warning once per revision and leave the active
revision unchanged until restart. Database/listener failures do not terminate the task.
Synchronization is stopped and awaited before the audit relay during shutdown.

`GET /admin/health` includes `config: { gatewayRevision, policiesRevision }` with
the responding replica's active revisions. These can differ from stored revisions
while a restart or a successful activation is pending. Revision values are not metric labels.

## Changing and Backing Up Documents

Use the Console for interactive edits or the admin API with the current revision.
Its forms change only what you edit: a setting they do not show stays in the object,
unless you change the type of a limit, service, middleware or policy.
The Console reloads after a conflict and warns when capacity changes require a restart.
For backups and declarative imports, use the database-backed CLI:

```bash
stargate config export --kind gateway --output gateway-backup.yaml
stargate config export --kind policies --output policies-backup
stargate config import --kind gateway --file gateway.yaml
stargate config import --kind policies --file policies
```

Export preserves exact stored content. Import validates gateway YAML/compilation or
policy diagnostics without requiring local upstream TLS or internal-context files.
It uses the current revision, rereads/retries once on conflict, and saves an audited
`cli_import` version when content changes. Replicas perform full preparation before
activation; invalid or unavailable local material leaves the previous snapshot active.
Edge picks up external CLI imports through its periodic database check.

The Helm chart keeps mounted ConfigMap files as seeds by default and no longer
restarts pods for gateway seed changes. Cluster-only `gatewayConfig.importOnUpgrade`
enables a hook that imports both documents after installs/upgrades, accepting that
those files replace Console edits. In edge, import via `kubectl exec` in the existing
pod instead of mounting its ReadWriteOnce SQLite PVC in a second Job pod. See
[CLI operations](cli.md#export-and-import-configuration-documents) and the
[chart guide](../k8s/stargate/README.md#gateway-configuration).

## Model

The gateway config is split into named objects:

- `ingress`: mandatory pre-authentication rate-limit binding and store deadline.
- `limits`: named rate-limit and quota strategies referenced by ingress and policies.
- `upstreams`: physical target pools.
- `services`: traffic actions that point to upstreams or compose other services.
- `middlewares`: request/response transforms.
- `policies`: auth, access-control, rate-limit, and quota checks.
- `routers`: ordered match rules that bind traffic to services, middlewares, and policies.

Routers are sorted by descending `priority`. Ties keep declaration order. Use high positive priorities for specific rules and a low negative priority for fallback routes.

## Minimal Example

```yaml
schema: stargate/v1

ingress:
  limit: ingress
  timeout: 250ms

limits:
  ingress:
    strategy: gcra
    params:
      max_burst: 600
      replenish_1_per: 5ms
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s

http:
  upstreams:
    users:
      targets:
        - url: http://users:8080
      load_balancer:
        strategy: round_robin
      transport:
        connect_timeout: 2s

  services:
    users:
      kind: load_balancer
      upstream: users

  policies:
    auth:
      kind: auth
      strategies: [jwt, api_key]
    default-rate:
      kind: rate_limit
      limit: default

  routers:
    users:
      priority: 100
      match:
        path:
          prefix: /api/users
      service: users
      policies: [auth, default-rate]
```

## Ingress admission

Every supplied YAML config and admin JSON submission must contain `ingress.limit`
referencing an existing named `gcra` or `token_bucket` rate limit. There is no
implicit binding or disable switch. Quota trackers, missing/blank references,
zero token-bucket capacity/refill rate, overflowing bucket lifetimes, and invalid durations reject startup,
reload, and admin saves. `ingress.timeout` defaults to `250ms` and must be a
positive, representable duration. Every request gets one shared traffic store
budget. Ingress, admin-principal, rate and quota checks spend from that budget
through connection acquisition and Redis responses. An exhausted check follows
its own `on_store_error` policy immediately. Time spent on other request work
does not consume the budget. The code default, the Helm chart, the quickstart
and the examples here use burst 600 with one request replenished every `5ms`
(200/s), sized for an office of 500 people behind one address;
[Cluster sizing](sizing.md#per-network-limits) shows the calculation and how to
redo it for a larger office.

Gateway requests first acquire process admission, then consume the gateway
plane's ingress allowance of the client network, before credential
verification, database lookup, or route matching. Invalid API keys/bearer
tokens, rejected auth/access policies, and nonexistent routes all consume
allowance. The client network is the address the listener resolved once at
ingress: an IPv4 address, or an IPv6 address truncated to the listener's
prefix (`IPV6_PREFIX` or `LISTENER_<NAME>_IPV6_PREFIX`, default /64, see
`docs/listeners.md`), so rotating addresses inside one subscriber's /64 never
opens a fresh bucket. Keys use that network only; changing credentials or
client headers cannot choose another bucket. The peer's forwarding headers count only
when the receiving listener trusts the peer (`TRUSTED_PROXIES` on the implicit
listener, `LISTENER_<NAME>_TRUSTED_PROXIES` with `LISTENERS`); an untrusted peer
is keyed by its socket address and its forwarding headers are removed. Without a
peer address, requests share the conservative `unknown` bucket. Keep
trusted-proxy entries restricted to the deployment's actual proxy peers. Behind
a load balancer or ingress controller, trust the proxy on that listener:
otherwise every client resolves to the proxy's address and shares one allowance
per plane, so a single client can exhaust it for everyone. See
`docs/listeners.md`.

Ingress uses its own key namespace, distinct from resource subject/org rate and
quota buckets even when both reference the same named limit. Each plane
(gateway, identity, admin) has its own bucket per client network with the same
`ingress.limit`: a flood on the gateway does not consume the sign-in allowance of
the same client. After admission,
authentication and selected resource policies still enforce their own limits
and `quota_cost`. Ingress allowances persist through reloads of the same named
limit because generations share limiter state; each request pins its ingress
binding and deadline with its runtime snapshot.

Ingress is a flood defense: it cannot tell apart the users behind one address.
Sharing capacity among them is the job of the limits that run after
authentication: the `default` limit and `rate_limit`/`quota` policies count each
authenticated subject or organization separately. An anonymous request charges
no implicit `default` limit: on a route without a `rate_limit` policy only
ingress bounds its network, and a route that needs a tighter cap adds a
`rate_limit` policy, which charges anonymous callers by client network. Three
fixed limits do not depend on this document: password attempts (20 failures per
network in five minutes, see the [password login guard](#password-login-guard)),
passwordless sign-in codes (30 requests per network in five minutes), and login
MFA and step-up codes (10 requests per user in five minutes, across networks and
shared by the two flows; they do not consume the 30 passwordless codes per
network, which only passwordless sign-in charges). See
[Cluster sizing](sizing.md#limits-that-do-not-depend-on-the-configuration). A
password attempt from a browser with a valid device cookie for the account
counts towards neither the 20 per-network failures nor the account/network
counter; without a valid cookie both apply as before.

Ingress denial returns `429 gateway.ingress_rate_limit_exceeded` with integer
seconds in `Retry-After` and `X-RateLimit-Scope: ingress`.
`ingress.on_store_error` accepts `allow` (default) or `deny`. Backend errors and
store-check timeouts allow traffic without a decision or limit headers by default.
`deny` returns `503 gateway.ingress_unavailable` with `Retry-After: 10`.
Unknown/incompatible limits and other configuration errors remain
`500 gateway.limit_configuration_invalid` with either setting. The enclosing total
request deadline still returns `504 gateway.timeout` if it expires first;
shutdown cancellation and process exhaustion retain their existing errors.
Allowed ingress checks do not overwrite resource response headers.

Use a Traefik rate limit as a safety net: `allow` removes the distributed per-IP
allowance during a store outage. It does not provide a local fallback counter.
These settings belong to the configuration document and apply on reload.

The edge profile keeps limits and security state in memory, bounded by
`STORE_MAX_MEMORY_MB` (default 256 MiB). Like Redis with `noeviction`, a full
store evicts nothing, so sessions and revocations are never lost to make room:
it refuses to create entries while existing ones keep updating. A limit check
that needs a new bucket then follows its `on_store_error` policy, and the limit
store reports degraded. Revocations are recorded even when the store is full;
other new security state, such as a new session, a login attempt counter, an OTP
challenge or OAuth state, fails closed with `503 auth.state_unavailable`.
Expired entries free their room within a second of their expiry.

The bound counts an estimate of each entry: its slot in the map, its key and its
value. An ingress bucket takes about 160 bytes (about 6,500 per MiB) and a
password attempt counter about 240 bytes (about 4,300 per MiB), so 256 MiB hold
about 1.6 million ingress buckets or 1.1 million attempt counters. The process
uses more memory than the estimate: allocator and table overhead, request
buffers and password hashing come on top, so keep the container limit well
above `STORE_MAX_MEMORY_MB`.

A flood of sign-in attempts can fill the store. Each attempt with an unknown
login identifier creates two attempt counters that live five minutes, and one
client network may try 20 times in five minutes. About 1,900 such requests per
second, from some 28,000 IPv6 /64 networks (fewer than one /48), keep 256 MiB
full. Until the flood stops and its counters expire, new sign-ins, OTP and MFA
challenges and OAuth flows that need new state answer `503`; existing sessions,
their renewal and revocations keep working. In the cluster profile Redis with
`noeviction` fails the same flows and also refuses updates that need more memory
(see `docs/redis-keys.md`). Keep a rate limit in front of Stargate and size the
store for the expected live state; see `docs/sizing.md`.

### IAM and admin limits

IAM endpoints (`/account/*`, `/oauth/*`, `/signup/*`, `/admin/*`, `/docs`,
`/i18n`, `/.well-known/*`, and the hosted `/auth` and `/stargate` apps) consume
the same `ingress.limit` as the gateway, before any credential is read, from the
bucket of their plane: identity endpoints and the hosted auth app charge the
identity plane, `/admin/*` and the Console the admin plane, and `/docs` the
identity plane (the admin plane on a listener without identity). Each plane has
one allowance per client network for the whole process, separate from the
gateway's.
IAM denials return `429 iam.ingress_rate_limit_exceeded` with
`X-RateLimit-Scope: ingress`. `ingress.on_store_error` also governs IAM ingress
and the admin principal check below: store failures/timeouts pass by default,
or return `503 iam.limiter_unavailable` with `Retry-After: 10` when set to `deny`.
Allowed IAM ingress checks add no limit headers.

Authenticated `/admin/*` principals then charge their own bucket of the named
`default` limit, keyed by identity: one per super-admin user (session and OAuth
access share it) and one per admin key. Automation through an admin key cannot
exhaust a console user's budget, or another key's, even from the same address.
Successful admin principal checks carry `X-RateLimit-*` headers with
`X-RateLimit-Scope: subject`; failed-open checks add none;
a denial returns `429 iam.rate_limit_exceeded`. These buckets have their own
namespace and never share state with gateway subject, org, or ingress buckets.
Requests without an authenticated admin principal are bounded by ingress only.

The [password login guard](#password-login-guard) and OTP flows enforce
their own request and attempt throttles. These security checks remain fail-closed on
store errors, as do JWT revocation/session checks and OAuth codes, refresh
families and interactions. Password-reset, signup, and passwordless
requests are also limited per recipient address, whatever the client IP
(see [per-recipient email limits](api-errors-and-messages.md#per-recipient-email-limits)).

`/livez` and `/readyz` bypass gateway admission and IAM limits. The console's
gateway page exposes the mandatory ingress limit, store-check timeout and
`on_store_error`, as well as the failure setting for each rate/quota policy. Editing
named objects preserves this top-level binding; when renaming/removing its
selected limit, select an existing replacement before saving.

## Password login guard

The JSON login and the hosted OAuth password form share the same guard; the
login MFA completion finishes the pending password login under the same
generation fence and records the completed login. Before
Argon2 runs, each password check reserves one attempt in every applicable bucket.
A wrong password keeps its reservations. A correct password or a verification
error such as hash-worker overload refunds that request's reservations.
A denied request refunds any reservations it had already made. Outstanding
reservations after cancellation or a failed refund expire with their buckets.

JSON and OAuth form logins check an exhausted network bucket before looking up
the user in SQL when the browser has no signed, unexpired device cookie. The
precheck charges nothing; the complete guard still reserves each attempt
atomically. A signed, unexpired cookie defers the complete check until after the
lookup, so a recognized browser can use its own allowance on a blocked network.
An entry for another account or a superseded login generation still falls back
to the shared limits after the lookup. Blocked requests receive the same answer
for existing and unknown accounts.

The source of an attempt is its client network: the IPv4 address, or the IPv6
address truncated to the receiving listener's prefix (default /64, see
`docs/listeners.md`). Addresses rotated inside one /64 are one source.

- **Per source network** allows 20 attempts in a five-minute window. The larger
  budget accommodates several users sharing an address and limits password
  spraying across different accounts.
- **Per account and source network** allows five attempts in a five-minute
  window. This gives users a few chances to correct a password while
  constraining repeated guesses from one source. Both fixed windows begin with
  the first reservation.
- **Per account across all IPs** applies a two-second pause after the fifth
  outstanding or failed attempt, doubling after each additional attempt
  to a maximum of 30 seconds. This slows distributed guessing while letting
  a subsequent attempt through after each pause. The bucket expires five
  minutes after its last reservation. Email and nickname share an account
  bucket. Unknown login names use the same policy with their normalized
  identifier.

A completed password login recognizes the account/source network pair for 30
days. The JSON login, OAuth password form and login MFA completion record the
network of the address resolved by the server after session issuance, once
password, MFA and password-expiry checks have completed. Each completed password
login renews the deadline. Thirty days covers routine returning users while
bounding recognition of an address that may be reassigned. Recognition follows
the network the counters use, so a returning IPv6 client is recognized after its
privacy address rotates within its /64.

A recognized pair skips the account-wide backoff bucket. Its per-network and
per-account/network limits still apply on every attempt, including during a
distributed attack, so recognition never widens what one network may try
against the account. New networks and expired recognition use all three
buckets. The password and any required MFA are still verified. A store error
while checking recognition rejects the attempt. A failed recognition write
is logged and leaves ordinary account backoff in effect. A password reset,
expired-password completion or revocation of every session deletes the
account's recognized networks, so an attacker's network loses the exemption
and returns to the account-wide pause.

### Device cookies

A browser that completed a password login for an account proves it with a signed
device cookie (OWASP, "Slow Down Online Guessing Attacks with Device Cookies").
The same three flows set it at the same point where they record recognition, and
each completed login renews it for 30 days. It is a JWT with one
`{ user, browser, login generation }` entry per account signed in from that
browser, at most eight entries; older accounts leave it. The login generation is
the value that a password reset or full revocation advances, so both retire every
cookie of the account. The cookie carries no readable personal data: identifiers
are opaque and the generation is a random value.

The cookie is `HttpOnly`, `SameSite=Strict`, scoped to `Path=/`, and, over HTTPS,
`Secure` with the `__Host-` prefix (`__Host-stargate_device`; plain HTTP uses
`stargate_device`). The gateway strips both names from upstream requests, and on
IAM hosts it drops upstream `Set-Cookie` for them like the session cookie.

An attempt whose cookie has a valid entry for the account charges only that
browser's fixed window: five failures in a five-minute window that starts with
the first reservation. It does not charge the per-network bucket or the
account-wide pause, so colleagues behind one address do not block each other
while password spraying from the same network still meets the network limit.
Once the browser's window is spent, its attempts use the shared limits until
the window ends. A missing, expired, unsigned, foreign-account or
superseded-generation cookie follows the shared limits, and every case answers
the same.

A sustained distributed attack can repeatedly take the next account-wide
attempt and delay sign-in from a new network. Recognition lets returning users
on the same network complete their login during that pause; the device cookie
lets a known browser do the same from any network. A shared address, or another
host in the same IPv6 /64, also shares recognition for this account until its
deadline.

Rejections leave the charged attempts and their deadlines in place, so
repeated requests during a pause do not extend it. The JSON API returns
`429 auth.login_rate_limited` with `Retry-After` for the bucket that refused
the request, rounded up to whole seconds.

## HTTP and WebSocket transport

`http.upstreams.<name>.transport.connect_timeout` defaults to `runtime.connect_timeout` (`5s`). A supplied
value must be a positive, representable integer duration with one of the units
`ns`, `us`, `ms`, `s`, `m`, `h`, `d`, or `w`. Zero, malformed, negative, and
overflowing values are rejected, including on upstreams that no service uses.
This setting bounds DNS, TCP, and TLS establishment for both HTTP and WebSocket
connections; response headers and lifecycle deadlines are separate concerns.

`transport.protocols` controls the prepared HTTP client's allowed protocols.
Omitting it or supplying `[]` permits HTTP/1.1 and HTTP/2. `[http1]` uses HTTP/1;
`[http2]` uses HTTP/2, including prior knowledge for cleartext targets. The
downstream request version does not override this upstream policy. WebSocket
proxying uses the HTTP/1.1 Upgrade handshake from
[RFC 6455 section 4](https://www.rfc-editor.org/rfc/rfc6455.html#section-4), so its
upstream must permit `http1`. An HTTP/2-only upstream rejects WebSocket dispatch
with `500 gateway.request_preparation_failed` and reason
`websocket_requires_http1`, before connecting. HTTP/2 extended CONNECT is not
supported. Downstream upgrades require a valid HTTP/1.1 `GET`, a single Host,
version `13`, and a single base64 key decoding to 16 bytes; invalid handshakes
return `400 gateway.websocket_upgrade_invalid` before upstream dispatch.

HTTPS uses the bundled WebPKI roots by default. The optional top-level `mtls`
block supplies the same custom server trust store and client identity to HTTPS
and secure WebSocket upstreams:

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
mtls:
  ca_cert_path: /etc/stargate/upstream-ca.pem
  client_cert_path: /etc/stargate/client-chain.pem
  client_key_path: /etc/stargate/client-key.pem
```

Both certificate files must contain at least one valid PEM-encoded X.509
certificate. Put the client leaf certificate first, followed by any
intermediates. The key file must contain exactly one supported, unencrypted
PKCS#1, PKCS#8, or SEC1 private key matching the leaf certificate. Missing,
empty, malformed, and mismatched material rejects the whole candidate; there is
no fallback to another identity. A supplied `mtls` block is checked even when
the candidate has no HTTPS upstreams. Server identity, trust, and validity are
still verified during each TLS handshake.

Clients are prepared before activation. A new generation reuses an upstream's
connection pools when its target URLs, enabled protocols, effective connect
timeout, and loaded TLS material match the active generation. Request-time
lookup only clones a prepared client. Replacing credential files alone does
not reload the clients. An unchanged save retains
the current generation if its revision is already active; restart the replica
to reload TLS material without changing the document. An unchanged save still
activates a document whose revision has not reached this replica. If a
candidate fails preparation, fix its files and save that candidate again;
existing prepared clients remain usable throughout.

Upstream HTTP and WebSocket sockets use `TCP_NODELAY`. HTTP clients keep up to
32 idle connections per origin to absorb short bursts while limiting open
sockets. Idle pool entries expire after 30 seconds. The regular HTTP/2 client sends a PING
after 20 seconds without receiving traffic, including on idle connections. A missing
acknowledgment after 5 seconds closes the connection, ahead of the default
30-second response header deadline. gRPC uses a separate client even on HTTP/2-only
upstreams. With a stream open, it sends a PING after 300 seconds without traffic
and waits 20 seconds for an acknowledgment, including when the client has finished
sending its request and is waiting for more response data. The pool closes idle
connections with no open streams before the first gRPC PING.
The interval respects the default five-minute minimum gRPC servers enforce
between PINGs without data.

WebSockets use the pinned transport's prepared trust roots and client identity,
with ALPN restricted to `http/1.1`. The connection's DNS destination, TLS server
name, and certificate verification always use the upstream URI. The
`preserve_host` middleware replaces the generated Host with exactly one incoming
value; it does not change the TLS identity or destination. Without it, the
handshake uses the target Host. HTTP and WebSocket requests share hop-by-hop
sanitization: the client's `Connection` field and every field it names are
consumed at ingress, before route middleware runs, so a later
`request_headers` value cannot be removed by the client. At dispatch only the
fixed hop-by-hop list is removed. The WebSocket client regenerates its Upgrade,
key, and version fields after that cleanup. Origin and offered subprotocols are
forwarded unless explicitly nominated as hop-by-hop fields; multiple subprotocol
fields are combined for negotiation.
The upstream's selected subprotocol is returned to the downstream client.
Extensions are not offered, and an upstream response that selects an extension
or repeats the selected subprotocol is rejected. Internal-context sanitization
and per-attempt signing run after the final handshake URI and headers are set.
Both sockets use the router's WebSocket limits (`websocket.max_message_bytes`,
default 8 MiB, and `websocket.max_frame_bytes`, default 1 MiB); a peer exceeding
them closes the relay instead of making the gateway buffer the message.

On IAM hosts (every host while `IAM_HOSTS` is unset), Stargate owns the origin of
its cookies. Gateway responses from upstreams on those hosts drop every
`Set-Cookie` for the `jwt` or `__Host-jwt` session cookie and the
`stargate_device` or `__Host-stargate_device` device cookie (names matched
case-insensitively), so an upstream cannot plant, replace, or delete them.
Other cookies pass through unchanged.

### Forwarded request headers

HTTP requests, failover attempts, mirrors, and WebSocket handshakes use the same
forwarding rules, including upstreams with `internal_context`. Trust depends on
the connection peer's address in the receiving listener's proxy sources
(`TRUSTED_PROXIES` or `LISTENER_<NAME>_TRUSTED_PROXIES`), independently of the
client IP derived from incoming headers. Processing happens in this order:

1. At ingress, before routing and any plane's middleware, discard `Forwarded`,
   `X-Real-IP`, and every `X-Forwarded-*` field from an untrusted or missing
   peer. This includes custom fields such as `X-Forwarded-Client-Cert` and
   `X-Forwarded-Ssl`, and it applies to IAM, admin, management, and gateway
   requests alike. Trusted proxy fields remain available to routing. Ingress
   also consumes the client's hop-by-hop fields: `Connection`, every field it
   nominates, and the fixed RFC 9110 §7.6.1 list. A WebSocket upgrade keeps
   `Connection: upgrade` and `Upgrade: websocket` for the handshake. At
   dispatch only the fixed list is removed, so a field named by the client's
   `Connection` no longer removes an operator-provided value.
2. Apply route middleware. Operator-provided forwarding metadata, such as
   `X-Forwarded-Prefix: /api` alongside `strip_prefix`, is preserved regardless
   of the original peer's trust.
3. At upstream dispatch, after hop-by-hop cleanup and before internal-context
   sanitization/signing, complete the forwarding fields without removing them.

- `X-Forwarded-For` appends the peer IP to the remaining or operator-provided chain.
  Multiple fields are merged into one in their original order. For an untrusted
  peer without middleware overrides, the chain contains only that peer IP.
  With no known peer, no hop is added.
- `X-Forwarded-Proto` preserves an existing value; otherwise it is `https`
  only when Stargate's listener terminates TLS, and `http` otherwise. A public
  HTTPS URL in `OAUTH_BASE_URL` or the issuer does not change this hop's scheme.
- `X-Forwarded-Host` preserves an existing value; otherwise it is the
  original incoming Host (including its port), or the HTTP/2 URI authority.
  This remains available when `preserve_host` is disabled or middleware changes
  Host, and survives replay to a different upstream.

Stargate does not generate `Forwarded` or `X-Real-IP`. Replay, failover and
mirrors retain the ingress facts and middleware output; every dispatch adds
the same gateway hop once.

## gRPC

Route gRPC calls by their path, such as `/example.Service/Method`. Use an
HTTP/2 upstream transport and an h2c route in Traefik for cleartext HTTP/2.
Requests whose content type starts with `application/grpc` use gRPC error
responses; gRPC-Web is not supported.

```yaml
http:
  upstreams:
    grpc-api:
      targets: [{ url: http://grpc-api:50051 }]
      transport: { protocols: [http2] }
  services:
    grpc-api: { kind: load_balancer, upstream: grpc-api }
  routers:
    grpc-api:
      match: { path: { prefix: /example.Service/ } }
      service: grpc-api
      response_mode: stream
      timeouts:
        request: none
        upload_idle: none
```

Router `timeouts.request` and `timeouts.upload_idle` override the corresponding
runtime values. A value is a positive duration or `none`; `none` is allowed only
when `response_mode: stream`. Use an unlimited upload idle timeout for client
streams with long pauses. `grpc-timeout` accepts up to eight digits followed by
`H`, `M`, `S`, `m`, `u`, or `n`; the shorter client or router deadline applies.
Each upstream attempt receives the remaining deadline as `grpc-timeout`, rounded
up to milliseconds or a coarser unit when necessary. With no deadline the header
is removed. A gRPC request to an HTTP/1-only upstream fails with `UNAVAILABLE`
without contacting the upstream. Eligible requests can fail over to another
service; the failover metric records the `protocol` reason.
The ingress and authentication stages before route selection remain bounded by
the runtime request timeout and any client deadline.

Before response headers, gateway errors use HTTP 200 with `grpc-status` and a
percent-encoded `grpc-message`, with an empty body. Authentication failures map
to `UNAUTHENTICATED`, access denial to `PERMISSION_DENIED`, missing routes to
`UNIMPLEMENTED`, limits to `RESOURCE_EXHAUSTED`, timeouts to
`DEADLINE_EXCEEDED`, and unavailable upstreams to `UNAVAILABLE`. Limit and
retry headers remain available. After response headers, timeout or cancellation
is reported in gRPC trailers. Backend responses and their trailers pass through.
The `stargate.gateway.grpc.responses` counter records statuses 0–16 with router
and service labels when headers or trailers provide a status.

## Routing

Supported matchers:

```yaml
match:
  all:
    - method: [GET, POST]
    - host:
        eq: api.example.com
    - path:
        prefix: /api/reports
    - header:
        name: x-version
        one_of: [v2, canary]
    - query:
        name: preview
        eq: "true"
    - cookie:
        name: cohort
        regex: "^(beta|staff)$"
    - source_ip:
        cidrs: [10.0.0.0/8, 127.0.0.1/32]
```

Matcher combinators:

```yaml
match:
  any:
    - path: { exact: /health }
    - path: { exact: /ready }
```

```yaml
match:
  not:
    header:
      name: x-blocked
      present: true
```

Path matcher operators:

- `exact`
- `prefix`
- `template`, for example `/api/users/{id}`
- `regex`

After ingress admission, the gateway builds a canonical path. Following
RFC 3986 §§2.1 and 2.3, it decodes percent-encoded ASCII letters, digits and
`-._~`, and uppercases the hex digits in all other escapes. It percent-encodes
literal non-ASCII text as UTF-8 bytes. For example, `/items/%41%3ab/` becomes
`/items/A%3Ab/` and `/caffè` becomes `/caff%C3%A8`. The query is separate and
path processing leaves it unchanged.

All four matchers compare paths with printable ASCII escapes (`%20` through
`%7E`) decoded, except for `%2F` and `%25`. Thus `/items/A%3Ab/` matches
`exact: /items/A:b/`, while `/a%252Fb` and `/a%2Fb` remain distinct. Write
route regexes with the printable characters themselves, as in `^/@scope/`,
and use uppercase escapes for encoded slashes (`%2F`), percent signs (`%25`),
control characters and non-ASCII bytes. Regex syntax applies as written.

The compiler applies the same path rules to `exact`, `prefix`, `template` and
the prefixes of `strip_prefix` and `add_prefix`. These values start with `/`.
In a template, `{id}` is a parameter and `%7Bid%7D` matches the literal text
`{id}`. The gateway preserves a trailing slash. Neither `exact: /health` nor
`template: /api/users/{id}` matches its counterpart with an extra trailing
slash. Use a segment `prefix` or a `regex` to accept both forms. A trailing
slash on a prefix is optional.

Each rewrite produces another canonical path before the next middleware or
policy runs. HTTP, WebSocket and gRPC upstreams, including failovers and
mirrors, receive the resulting canonical path. The signed context retains
the canonical paths before and after rewrites.

Invalid paths return `400 gateway.path_invalid` (gRPC `INVALID_ARGUMENT`).
This includes incomplete or invalid percent escapes, backslashes (literal or
encoded), empty segments between slashes, and `.` or `..` segments. The segment
checks also treat `%2F` as a separator. When checking for dot segments the
gateway ignores parameters starting with `;` or `%3B`.

Encoded slashes require `allow_encoded_slashes: true` on the selected router.
The default is `false`. Enable this only on a specific router for an API that
accepts encoded slashes inside identifiers. Keep it off on a general router
that also covers paths with their own routes. For example, `/reports%2Fx`
does not match `prefix: /reports`. The following router forwards
`/projects/a%2fb` as `/projects/a%2Fb` and keeps the other checks in force.

```yaml
http:
  routers:
    project:
      match: { path: { template: "/projects/{id}" } }
      allow_encoded_slashes: true
      service: projects
```

Put the required policies on the general route and open only specific
exceptions. Path parameters such as `/items;color=blue/` remain part of the
matched path. Some upstream frameworks remove these parameters before
selecting a resource. Check how the upstream interprets them when defining
exceptions.

The gateway forwards `OPTIONS` preflights to the upstream, adds no CORS
headers and leaves response compression to the upstream.

Value matcher operators for `host`, `header`, `query`, and `cookie`:

- `eq`
- `prefix`
- `suffix`
- `contains`
- `regex`
- `present`
- `one_of`

Exactly one operator must be set per matcher.

Fallback route:

```yaml
http:
  services:
    not-found:
      kind: direct_response
      status: 404
      body:
        json:
          code: ROUTE_NOT_FOUND

  routers:
    fallback:
      priority: -1000
      match:
        path:
          prefix: /
      service: not-found
```

## Middleware

A rewrite changes only the path. `strip_prefix` uses the same comparison as a
route prefix and removes the corresponding segments from the canonical path.
For example, stripping `/@scope` from `/%40scope/a%3Ab` leaves `/a%3Ab`.
`add_prefix` prepends the canonical prefix. The `pattern` in
`replace_path_regex` runs on the canonical path, so `^/%40scope/` selects an
encoded `@`. A `replacement` containing a literal `?` or `#` fails compilation.

```yaml
http:
  middlewares:
    strip-api:
      kind: strip_prefix
      prefixes: [/api]

    add-v2:
      kind: add_prefix
      prefix: /v2

    legacy-rewrite:
      kind: replace_path_regex
      pattern: ^/api/legacy/(.*)$
      replacement: /v2/$1
```

Header transforms:

```yaml
http:
  middlewares:
    request-headers:
      kind: request_headers
      remove: [x-debug]
      set:
        - name: x-app-name
          value: stargate
      add:
        - name: x-extra
          value: "1"

    response-headers:
      kind: response_headers
      remove: [server]
      set:
        - name: cache-control
          value: no-store
```

Preserve original `Host` when proxying:

```yaml
http:
  middlewares:
    preserve-host:
      kind: preserve_host
```

## Traffic Services

Load balanced upstream:

```yaml
http:
  upstreams:
    api-v1:
      targets:
        - url: http://api-v1-a:8080
        - url: http://api-v1-b:8080
      load_balancer:
        strategy: round_robin

  services:
    api-v1:
      kind: load_balancer
      upstream: api-v1
```

### Credential forwarding

Upstreams default to `forward_credentials: false`. Before HTTP dispatch or a
WebSocket handshake, Stargate removes `Authorization`, `x-api-key`, the `jwt`
and `__Host-jwt` session cookies, the `stargate_device` and
`__Host-stargate_device` device cookies, and the `token`, `access_token`, and
`jwt` query parameters, including percent-encoded parameter names. Without
internal context, cookie removal tolerates application values such as JSON or
comma-separated consent values: only those four cookie names are removed,
preserving other cookie bytes and items without `=`. Internal-context dispatch
keeps its strict cookie parsing.
Malformed percent encoding in a query parameter name is retained unchanged
without internal context; credential parameters are still removed. With internal
context, malformed names return `400 request.invalid` before dispatch.
The cleanup runs after request-header middleware, including on failover and
mirror attempts.

A `request_headers` middleware that sets `Authorization` or `x-api-key` is
subject to the same cleanup unless `forward_credentials: true`. Static backend
secrets should not be stored in the configuration document (database, Console,
or exports). Backend service credentials will be a separate feature using
secret references.

An OAuth resource server that validates incoming tokens itself may opt in:

```yaml
http:
  upstreams:
    resource-server:
      targets:
        - url: https://resource.example.com
      forward_credentials: true
```

This forwards `Authorization`, `x-api-key`, the `jwt` cookie (or `__Host-jwt`
over HTTPS), and token query parameters to that upstream. `Proxy-Authorization`
is never forwarded, and fields nominated by `Connection` are always removed by
hop-by-hop cleanup.
Credential forwarding cannot be enabled together with `internal_context` on
the same upstream.

### Internal context

An upstream may declare the audience that will receive Stargate's signed
internal request context:

```yaml
http:
  upstreams:
    orders:
      targets:
        - url: http://orders:8080
      internal_context:
        audience: urn:stargate:service:orders
```

`audience` is required, must not be blank, and is limited to 256 UTF-8 bytes.
Omitting `internal_context` emits no signed context. Credential forwarding
still requires the explicit opt-in described above.

Stargate parses and compiles the block and preflights the separate signing key
and matching public `kid` before activation. A rejected startup or activation
never replaces the previous active graph. Do not enable the block for an
upstream until its deployed consumer follows the fail-closed validation and
ownership requirements in `docs/internal-context-consumer-guide.md`. Keep real
enablement evidence with the responsible deployment or release record.

`stargate-context` is reserved to the gateway. It cannot be added, set, or
removed by request/response header middleware, and cannot be returned by a
`direct_response` service. Matching is case-insensitive.

Signed HTTP attempts and WebSocket handshakes await a fixed CPU worker pool.
Its queue capacity/deadline are configured with `INTERNAL_CONTEXT_SIGNING_*`
environment variables, independently from the gateway YAML. Full/expired queues
return local `503 gateway.overloaded` (`phase=signing`) without failover or
upstream health changes. See [signing admission](internal-context-operations.md#signing-admission)
and the [performance report](gateway-performance.md) for defaults and measurements.

The signer is configured independently from OAuth/OIDC keys:

```bash
cargo run --features edge -- internal-context generate-key \
  --output-dir .stargate/internal-context \
  --kid stargate-internal-current
```

The command creates `private.pem` and a matching public-only `jwks.json`, sets
restrictive Unix permissions, and refuses to overwrite either file. RSA keys
default to 2,048 bits; `--bits` accepts 2,048, 3,072, 4,096, or 8,192.

```dotenv
INTERNAL_CONTEXT_ALGORITHM=RS256
INTERNAL_CONTEXT_ISSUER=https://auth.example.com/internal-context
INTERNAL_CONTEXT_KID=stargate-internal-current
INTERNAL_CONTEXT_PRIVATE_KEY_PATH=.stargate/internal-context/private.pem
INTERNAL_CONTEXT_JWKS_PATH=.stargate/internal-context/jwks.json
INTERNAL_CONTEXT_TTL_SECS=30
INTERNAL_CONTEXT_CLOCK_SKEW_SECS=5
INTERNAL_CONTEXT_JWKS_CACHE_MAX_AGE_SECS=60
```

Only RS256 is accepted in version 1. Server startup does not generate missing
internal keys; generation is an explicit CLI action. The JWKS file must contain
public RSA keys with unique `kid` values and may contain both current and
retiring keys. The active `kid` must match the private signing key. Public keys
are exposed separately at `/.well-known/stargate-context-jwks.json`; the
OAuth/OIDC JWKS is unchanged.

Rotate keys in this order:

1. Roll/restart Stargate with the current signer and both public JWKs.
2. Allow downstream caches to observe the overlapping JWKS and validate the
   new key through unknown-`kid` refresh.
3. Roll/restart Stargate with the new private key and
   `INTERNAL_CONTEXT_KID`, while continuing to publish both public keys.
4. After the last old signer stops, retain the old public key for at least the
   token TTL, maximum clock skew, and downstream JWKS cache overlap.
5. Remove the old public key and roll/restart again.

The signer and JWKS are loaded into memory at process startup; editing the
files alone does not rotate a running process. Metrics, alert guidance,
permissions, drills, benchmarks, rotation, recovery, and compromise response
are documented in `docs/internal-context-operations.md`.

### Upstream Health

Each upstream target is fronted by a circuit breaker. Two independent signals
drive it:

- **Active liveness probe** — periodic HTTP request to `liveness_probe.path`, or
  a gRPC health check when `liveness_probe.protocol: grpc`.
- **Passive feedback** — outcomes of live proxied traffic. Transport errors and
  `502`/`503`/`504` responses count as failures; any other received response
  counts as a success. Mirror (shadow) traffic never affects the breaker.

After `circuit_breaker.fail_threshold` consecutive failures the target is
removed from selection for `circuit_breaker.cooldown`, then a single probe
request is admitted to test recovery before traffic is restored.

```yaml
http:
  upstreams:
    api-v1:
      targets:
        - url: http://api-v1-a:8080
        - url: http://api-v1-b:8080
      load_balancer:
        strategy: round_robin
        liveness_probe:
          path: /health
          interval: 5s          # default 5s
          timeout: 2s           # default 2s
        circuit_breaker:
          fail_threshold: 3      # default 3 consecutive failures
          cooldown: 30s          # default 30s before a recovery probe
```

Both `liveness_probe` and `circuit_breaker` are optional; omitting
`circuit_breaker` uses the defaults shown above.

`liveness_probe.timeout` is a positive, representable duration (default `2s`)
that bounds both connection establishment and the total probe request. It
applies to HTTP and gRPC probes; invalid or zero durations fail compilation
with the timeout field's path.

For gRPC, set `protocol: grpc` and optionally `service` to the service name for
`grpc.health.v1.Health/Check`; the default is the empty service name. The
upstream must enable HTTP/2. Only a successful gRPC response with status
`SERVING` marks the target healthy. Both HTTP and gRPC probes use the upstream's
prepared TLS trust and client identity, including the configured mTLS material.
HTTP probes require `path` and cannot specify `service`; gRPC probes accept
`service` and cannot specify `path`. HTTP probes use HTTP/2 prior knowledge
when the upstream disables HTTP/1, including h2c for cleartext targets and
ALPN `h2` for TLS targets.

```yaml
http:
  upstreams:
    grpc-api:
      targets: [{ url: http://grpc-api:50051 }]
      transport:
        protocols: [http2]
      load_balancer:
        strategy: round_robin
        liveness_probe:
          protocol: grpc
          service: example.Service
          interval: 5s
```

Weighted traffic split:

```yaml
http:
  services:
    api-split:
      kind: weighted
      services:
        - name: api-v1
          weight: 95
        - name: api-v2
          weight: 5
```

Mirror traffic:

```yaml
http:
  services:
    api-with-shadow:
      kind: mirror
      service: api-v1
      mirrors:
        - service: shadow-api
          percent: 100
```

Failover by transport error, incompatible gRPC upstream protocol, and selected
response status for eligible operations:

```yaml
http:
  services:
    api-resilient:
      kind: failover
      # Automatic replay uses the eligible methods listed below; POST/PATCH dispatch once.
      service: api-primary
      failovers: [api-backup]
      on_status: [502, 503, 504]
```

Direct response:

```yaml
http:
  services:
    maintenance:
      kind: direct_response
      status: 503
      headers:
        - name: retry-after
          value: "60"
      body:
        text: maintenance
```

Admitted mirrors and eligible upstream attempts with possible later failover
branches buffer the request body, including transport-only failover. A chain of
local direct responses does not need a failover buffer. The per-request cap is `runtime.replay_body_bytes`
(default `2097152`, or 2 MiB).
When only mirrors need replay, an oversized `Content-Length` skips mirrors and
streams the primary request. A buffered body crossing the per-request cap
returns `413 gateway.replay_payload_too_large`.

Nested services retain their execution boundaries. A child completes its own
failover chain before its parent examines the resulting response or transport
error. Each failover service applies only its own `on_status` list: a parent's
`[503]` does not adopt a fallback child's `[404]`. Weighted choices remain
deterministic for the request seed; an unavailable chosen branch can be skipped
by its enclosing failover without selecting another weighted choice.

Upstreams are selected when execution enters their leaf, so unused fallback
branches do not advance a balancer or reserve a half-open circuit probe. If all
remaining branches are unavailable, the last response (including its body) or
transport error is returned. Direct responses and unavailable leaves do not
increment network attempt numbers; nested network dispatches share the primary
counter, and each shadow task starts its own counter at one.

Mirrors belong to the service branch that declares them. Each entered mirror
boundary dispatches its sampled, admitted shadows once, when its main branch
reaches an available upstream or direct response. Shadows of unused or entirely
unavailable branches receive no traffic and reserve no capacity. A mirror
around a failover runs once for that branch; a mirror inside a selected fallback
runs only when that fallback is entered. Shadow plans follow the same nested
rules, replay eligibility, and shared resource budgets. An unused fallback's
mirrors cannot require a mutation's body to buffer.

Discarded responses are consumed frame by frame, without collecting them, up to
`runtime.discarded_body_bytes` (default 64 KiB) and an absolute
`runtime.discarded_body_timeout` (default 250 ms). Progress cannot reset that
absolute deadline. The remaining request/mirror budget can end disposal sooner.
An already-received frame may cross the byte cap; no subsequent frame is read.
Small bodies can drain fully and allow connection reuse.

## Automatic replay and mutations

Automatic failover is eligible only for `GET`, `HEAD`, `OPTIONS`, `TRACE`, `PUT`,
and `DELETE`, following [RFC 9110 §9.2.2](https://www.rfc-editor.org/rfc/rfc9110.html#section-9.2.2).
The same eligibility decision governs transport-error and configured
`on_status` failover, including shadow plans. `POST`, `PATCH`, `CONNECT`, and
unrecognized methods receive one dispatch attempt: after an attempted dispatch,
a connection failure returns the error and a configured failure status returns
that response with its body intact. The backend might have committed before the
connection failed, so an absent response is insufficient evidence to retry.

An `Idempotency-Key` header does not establish idempotent semantics. There is no
route override or mutation-retry switch. A future extension for idempotent
operations on other methods would require an explicit operation contract and
integration proof of deduplication shared by every possible target. Clients
should reconcile uncertain mutation outcomes using their application's own
operation contract before deciding whether to submit another request.

Unavailable/unhealthy candidates may still be skipped during service selection,
before any dispatch. Thus a mutation can go directly to an available fallback
without repeating an attempted operation. Signing/preparation failures and
client-body errors terminate the request instead of triggering failover or
penalizing upstream health. The prepared HTTP clients disable hidden transport
retries; the executor owns every automatic retry and issues fresh context per
eligible network attempt, with the selected audience and attempt number.

Eligibility is determined before reserving replay storage or reading the body.
A mutation without admitted mirrors streams beyond `runtime.replay_body_bytes`,
even if its service has alternatives or the replay-memory budget is occupied.
Eligible multi-attempt plans retain their required replay cap and reservation.
Mirrors are deliberate shadow copies and still require their existing buffer
and budgets; buffering a mutation for a mirror does not make its primary or
shadow failover eligible. For optional mirrors, known oversized bodies or
reservation failures skip the mirrors as before; an unknown-length body that
exceeds an admitted mirror buffer is rejected before any dispatch.

## Runtime deadlines and resource budgets

All settings below are optional. Durations must be positive and representable;
capacities and byte counts must be positive bounded integers. Unknown `runtime`
fields are rejected. `replay_body_bytes` cannot exceed `replay_memory_bytes`.
These defaults are a finite baseline for the later capacity measurements.

```yaml
runtime:
  primary_concurrency: 1024
  mirror_concurrency: 64
  replay_body_bytes: 2097152
  replay_memory_bytes: 67108864
  upload_idle_timeout: 15s
  connect_timeout: 5s
  response_header_timeout: 30s
  response_body_idle_timeout: 30s
  discarded_body_timeout: 250ms
  discarded_body_bytes: 65536
  mirror_timeout: 5s
  request_timeout: 60s
```

Primary admission uses a process-wide permit before authentication and route
matching. Exhaustion returns `503 gateway.overloaded` promptly. A permit stays
with the response body through completion, failure, or drop, and with an
upgraded WebSocket task until the session ends. Mirror permits are acquired
before buffering/spawning; excess candidates are skipped without waiting tasks.
If mirrors are the only reason to buffer, exhausted mirror or memory capacity
skips mirroring and streams the primary. If failover requires buffering,
exhausted memory returns `503 gateway.replay_memory_exhausted`.

Each replay buffer reserves its full per-request cap before allocation, keeping
allocated replay capacity within the aggregate budget. Immutable bytes share
that reservation across primary attempts, mirror tasks, and rebuilt outbound
bodies. It is released when the last byte owner drops. This budget covers replay
storage, not Hyper/TLS/network buffers. With the defaults, up to 32 full replay
reservations fit within 64 MiB; the 64 mirror slots also cover other phases.

`primary_concurrency`, `mirror_concurrency`, and `replay_memory_bytes` are fixed
at startup. Reloads share the same process controller; candidates changing these
capacities are rejected and leave the previous snapshot active. Restart to apply
capacity changes. Other settings are validated, published, and pinned with the
request's snapshot.

A finite request has one absolute `request_timeout` beginning at admission,
covering authentication, policy work, upload, all failover attempts, disposal,
and response body forwarding. Each attempt also has a response-header deadline
from dispatch, including connection and upload. The HTTP connection deadline
covers DNS, TCP, and TLS together, using the upstream override when supplied.
An upload with no nonempty data or trailers for `upload_idle_timeout` returns
`408 gateway.upload_timeout`. The same idle policy applies to replay buffering
and directly streamed uploads; empty frames cannot keep an upload alive.

Long-lived HTTP responses require an explicit route policy:

```yaml
http:
  routers:
    events:
      match: { path: { prefix: /events } }
      service: event-service
      response_mode: stream  # default: finite
```

WebSocket routes can bound both sockets explicitly:

```yaml
http:
  routers:
    socket:
      match: { path: { prefix: /socket } }
      service: socket-service
      websocket:
        max_message_bytes: 8388608  # default: 8 MiB
        max_frame_bytes: 1048576    # default: 1 MiB
```

For ordinary HTTP, `stream` retains the inherited request budget through
response headers, then uses `response_body_idle_timeout` and primary admission
without a fixed response lifetime. An explicit router request timeout also
applies after headers; `none` removes that deadline. gRPC streams retain the
effective router/client request deadline after headers. Nonempty data and
trailers count as progress. Uploads use the router's upload idle and request
budgets, including on response-stream routes.
WebSocket DNS/TCP/TLS uses the selected upstream's connect timeout; the upstream
Upgrade handshake then uses `response_header_timeout`. Both are capped by the
remaining total budget, as is the downstream upgrade. Frame receipt and
forwarding use the body idle policy; a stalled sink also expires. The tracked
task retains its runtime and primary admission until disconnect, idle expiry,
or shutdown. WebSockets use the first selected upstream and do not replay or
mirror frames.

When shutdown ends a WebSocket relay, Stargate sends Close `1001` (Going Away)
with reason `gateway shutting down` to both peers. Idle expiry sends `1001`
with reason `idle timeout`, and an explicit router `timeouts.request` deadline
sends `1001` with reason `request timeout`. If the backend drops without Close,
the client receives `1011` with reason `upstream connection lost`; if the client
drops, the backend receives `1001`. Stargate does not use the IANA-registered
`1014` (Bad Gateway): common libraries, tungstenite included, reject it on
receipt as a protocol violation.
A Close received from either peer is forwarded with its original code and reason.

The two closing handshakes run in parallel, outside request cancellation, with
a fixed `WEBSOCKET_CLOSE_TIMEOUT` of 5 seconds for sending Close and receiving
the peer's reply. The remaining `SERVER_SHUTDOWN_TIMEOUT_SECS` budget can shorten
this limit, including when shutdown begins during an existing close exchange.
The task retains its admission until closure completes or the limit expires.
An unresponsive peer is disconnected and logged at debug level. A data frame
whose send was interrupted is flushed before Close; the serialized remainder
stays in the transport's write buffer.

Before headers, deadline expiry returns `504 gateway.timeout` with a bounded
`phase` parameter, and shutdown cancellation returns `503 gateway.cancelled`.
After headers, expiry/cancellation terminates the body/session; it cannot replace
the committed status with JSON or start a retry. Local timeout/cancellation does
not eject a target from the circuit breaker. Transport failure remains
`502 upstream.connection_failed`; automatic failover requires an eligible
operation and an available alternative.

Mirror tasks have an independent absolute `mirror_timeout`, including every
attempt and disposal; they may finish after the primary. Both mirrors and
WebSocket tasks are tracked. After the shutdown readiness delay, the shared
controller rejects new admission and cancels active gateway work. HTTP and TLS
listeners stop, connections drain within `SERVER_SHUTDOWN_TIMEOUT_SECS`, remaining
connections are cancelled, and tracked gateway tasks are drained before hooks.

The active upstream snapshot also exposes `stargate.gateway.upstream.targets`,
with bounded upstream-name and state labels (`healthy`, `unhealthy`,
`circuit_open`). Observation never advances a circuit or reserves a probe.
`stargate.db.pool.connections` and `.max` describe the initialized SQL pool.
HTTP server instruments distinguish `stargate.request.kind=iam|gateway`, so
non-gateway and gateway latency histograms can be queried separately.
See [Monitoring](monitoring.md) for OpenTelemetry instrument names, cumulative
counter identity, histogram buckets, recommended views and the alert catalog.
All duration histograms use seconds (`s`); no backend-specific monitoring
resources are bundled.

`stargate.gateway.resources.active` is an up/down counter with only `stargate.kind`:
`primary` (requests/sessions), `mirror` (reserved slots/tasks), and `replay_memory`
(reserved bytes). All three return to zero after gateway work drains.
`stargate.gateway.rejections` uses bounded `stargate.kind` labels: `primary`,
`replay_memory`, `ingress`, and `signing`.
`stargate.gateway.timeouts` uses bounded `stargate.phase` labels (`total`, `upload`, `ingress`,
`connect`, `response_headers`, `response_body`, `disposal`,
`websocket_handshake`, `websocket_idle`). None contain URLs, credentials, or
request IDs.

`stargate.gateway.duration` and `stargate.gateway.upstream.duration` end at
response headers. The upstream instrument includes dispatch preparation and
signing. `stargate.gateway.transfer.duration` records seconds until each
upload, downstream body, or accepted WebSocket completes or terminates. Its only
labels are `stargate.phase` (`upload`, `response_body`, `websocket`) and
`stargate.outcome` (`complete`, `error`, `timeout`, `cancelled`, `dropped`). Each
guarded downstream body is recorded once, including empty bodies; a dropped client body
and process cancellation are separate outcomes. Body lifetime starts when the
response wrapper is created, so it is a separate phase, not the end-to-end
duration. WebSocket lifetime starts after the upstream handshake.
Local errors returned before a response wrapper is created have header latency only.

`stargate.config.reloads` uses `stargate.config_kind` (`gateway_config`,
`policies`) and bounded `stargate.outcome` (`success`, `error`,
`transport_error`, `internal_context_error`, `quota_activation_error`). Preparation
failures retain the current snapshot; repaired TLS files can activate on a later
reload. No metric label contains a file path, target URL, token, or request ID.

`stargate.gateway.response.disposals` counts completed disposal outcomes;
`stargate.gateway.response.disposal.bytes` and
`stargate.gateway.response.disposal.duration` record observed data bytes and
elapsed seconds. Their only dimensions are `stargate.disposal.kind`
(`failover`, `mirror`) and `stargate.outcome` (`drained`, `byte_limit`, `timeout`,
`body_error`, `cancelled`). They contain no target URLs, credentials, or body contents.
`stargate.gateway.mirrors` records `dispatched` at task creation and a final
`success`, `abandoned`, `timeout`, `body_error`, `cancelled`, or `error` after execution and
disposal finish. Skipped candidates use `skipped_capacity`, `skipped_memory`,
`skipped_payload`, or `skipped_shutdown`. `abandoned` means the byte budget was reached; `error` means
execution failed before a disposable response was available. Shadow outcomes
never change primary upstream health.

## Policies

```yaml
http:
  policies:
    auth:
      kind: auth
      strategies: [jwt, api_key]

    app-user-auth:
      kind: auth
      strategies: [oauth]
      audience: gateway

    query-token-auth:
      kind: auth
      strategies: [jwt]
      allow_query_token: true

    reports-read:
      kind: access_control
      resource: financial_reports:read

    burst:
      kind: rate_limit
      limit: default

    daily-quota:
      kind: quota
      limit: daily
```

`jwt` accepts Stargate native session tokens, `api_key` accepts API keys, and
`oauth` accepts user access tokens issued by Stargate's Authorization Code
flow. Every policy containing `oauth` must configure one exact `audience`.
The OAuth client must be registered for that audience and request it during
authorization. OAuth client-credentials tokens are not user identities and
are not accepted by this strategy.

Routing precedes credential verification. A router with no policies treats the
request as anonymous and performs no credential verification, even when it carries
a valid session cookie, bearer token or API key. An upstream configured with
`internal_context` receives a signed anonymous context. The caller's
`attrs.rate_limit` and `attrs.quota`, including billing quotas, are not applied:
the gateway has not identified a subject for this request.

Auth, access-control, rate-limit and quota policies all use identity, so attaching
any of them enables credential verification. For optional identity on a public
router, attach the `burst` policy above (`kind: rate_limit`, `limit: default`),
for example with `policies: [burst]`. Valid credentials then identify the caller
for personal limits, attribute-selected quotas and internal context; a caller
without a usable verified credential remains anonymous. Attach an `auth` policy
when a verified identity is required, such as a route that must account for
every request against a personal billing quota. An unmatched request returns
`404` directly.

Gateway verification reads revocation and the current subject together from the
store; identities are not cached locally. A completed token revocation or logout
therefore applies to the next verification. Only the OAuth client's enabled flag
and registered audiences are cached, for at most five seconds from the SQL read's
start. Admin client changes invalidate that cache immediately on the receiving
replica; other replicas observe them within five seconds. Provider client reads
and client secrets are not cached.

The gateway reads the `token`, `access_token`, and `jwt` query parameters only
when a router's attached `auth` policy sets `allow_query_token: true`; without
it they are not credentials. Query credentials travel in logs, referrers, and
caches, so prefer the `Authorization` header or the session cookie. An auth
policy with `allow_query_token: true` on a router is enough even when that
router attaches more than one auth policy. The parameters remain subject to
credential forwarding cleanup before dispatch unless the upstream sets
`forward_credentials: true`.

Attach policies on a router:

```yaml
http:
  routers:
    reports:
      priority: 100
      match:
        path:
          prefix: /api/reports
      service: reports
      policies: [auth, reports-read, burst, daily-quota]
```

Policy order in the runtime is fixed: auth, access control, rate limit, quota. The list on the router declares which policies apply.

Gateway requests with a verified subject run through rate-limit selection. If no
router policy selects a limit, the gateway uses the named `default` limit. A
subject-scoped `rate_limit` policy is the resource-specific override and applies
to anonymous callers too:

```yaml
http:
  policies:
    reports-burst:
      kind: rate_limit
      limit: reports
```

Every supplied config must include `limits.default`, using GCRA or a positive,
representable token bucket. The implicit resource check for a verified subject
and the per-principal `/admin/*` limit select this default by name; deleting it
is a compile error. Generated configs
provide GCRA burst `100` replenishing one request per `1s`, alongside the separate
mandatory ingress limit. There is no allow-on-missing or resource rate-limit
disable switch. Rate policies must reference rate strategies, and quota policies
must reference `quota_tracker`.

The mandatory ingress check is separate from this resource check: ingress
counts the client network on every request before credential verification,
regardless of any personal limit. An anonymous request on a router without a
subject-scoped `rate_limit` policy charges no resource rate limit: only ingress
bounds its network. A verified subject on such a router still charges the
implicit `default` bucket, keyed by the subject. A subject-scoped `rate_limit`
policy applies to any caller and keys an anonymous one by its client network. A
policy with `scope: org` handles callers without an organization according to
`on_missing` (see [Org-scoped limits](#org-scoped-limits)): `skip` leaves them
with ingress alone, `ip_fallback` charges the organization's network bucket, and
`deny` rejects them. Both traffic checks still access the state store and follow
their traffic-limit failure settings; skipping credential verification does not
disable ingress.

Users and API keys identified through an attached policy can select a rate limit
by setting `attrs.rate_limit` to a named limit. This overrides the implicit
default and also overrides an explicit router policy whose limit is `default`.
A non-default router policy still wins, so endpoint-specific limits stay
enforced. A router without policies has no verified subject and never reads
this attribute.

Quota is selected independently from rate limiting. A router `quota` policy or
verified subject's `attrs.quota` selects a named `quota_tracker` limit; when
both a rate limit and quota are selected, both checks run. Subject attributes
are available only when an attached policy enables credential verification.
A router without policies does not charge the subject's `attrs.quota`, including
long billing quotas, even if the request carries valid credentials.

### Quota windows

`quota_tracker` has two classes, chosen by `period`:

- `second`, `minute`, `hour` are **short quotas**. Their fixed-window counter
  lives in the state store (Redis or the edge memory store) next to rate
  limits. Losing the store resets them at most one window early.
- `day`, `week`, `month`, `year` are **long quotas**. Their balance lives in the
  `quota_usage` PostgreSQL/SQLite table, so a Redis flush, an eviction, or an
  edge restart does not reset it. A long quota requires an explicit IANA
  `timezone`; a week starts on Monday.

Calendar periods use local midnight boundaries, so a daylight-saving day can be
23 or 25 hours long. `anchor_day` (1..=28, `month` only) moves the start of a
billing month to that day: for example, an organization billed on the 15th
selects a limit with `anchor_day: 15` through `organizations.attrs.quota`.
Different organizations can therefore select different named billing limits.
Changing the period, time zone or anchor of a named long quota preserves the
current window and every unit already charged, including reserved units. SQL
stores the current window's end for each bucket. The new calendar takes effect
at that end. If a new calendar window overlaps the boundary, its first balance
covers only the part after the old window. Replicas and restarts keep the same
stored boundary. A change to the limit applies to new reservations against the
existing balance.

```yaml
limits:
  monthly:
    strategy: quota_tracker
    params:
      limit: 100000
      period: month
      timezone: Europe/Rome
  billing-15:
    strategy: quota_tracker
    params:
      limit: 500000
      period: month
      timezone: Europe/Rome
      anchor_day: 15
```

Each replica reserves a batch with one atomic SQL statement and spends it in
memory, so the request path performs no quota round trip. The batch starts at 1%
of the limit (at most 1024 units) and halves as the remaining headroom shrinks.
Reserved units count as used as soon as SQL charges them, so replicas can never
exceed the limit. Each crash or reservation timeout can strand at most one
batch per bucket. A batch caps out at `max(1, min(limit / 100, 1024))` units
unless the request itself costs more. Batches belong to the process and can be
reused by later configurations of the same named quota. SQL authorizes new
reservations against each quota's activated definition (limit, period, time
zone and anchor). Snapshots with the same unchanged definition can reserve
across document versions. The first replica to activate a change retires the
previous definition. Replicas serving it can spend units they already reserved
until their batches expire, and new reservations return
`503 gateway.limiter_unavailable` until the replicas apply the change. A
configuration saved for restart only changes quota permissions when a replica
activates it, including when a replica starts during scale-up, crash recovery,
or a rolling restart. Restart all replicas together for restart-required changes
to durable quota definitions; the admin save response lists the affected quotas
in `durableQuotaWarning`. Each SQL reservation
attempt has a 5-second timeout, including a retry. If the request runs out of
traffic budget while a reservation is in flight, its cost is still deducted
from any batch the reservation returns. When a reservation is refused for lack
of capacity, the replica caches the balance and denies requests that no longer
fit until the window ends.

A long quota belongs to an authenticated subject or an organization, never to a
client address that anyone can change. Compilation rejects a long quota with
`on_missing: ip_fallback`, and a subject-scoped long quota on a router without
an `auth` policy, naming the policy. At runtime, a check keyed by the client
address never reaches SQL: it returns `500 gateway.limit_configuration_invalid`.
Each replica removes the balances of deleted users, API keys and organizations
every ten minutes, in batches of 1000 rows.

Long quotas are always **fail-closed**: a SQL failure or an exhausted traffic
budget (`ingress.timeout`, shared with the request's other traffic checks)
returns `503 gateway.limiter_unavailable` even when the policy says
`on_store_error: allow`, because admitting traffic without charging it would
exceed the limit. The `x-quota-remaining` header reflects this replica's exact
consumption plus its latest shared reservation; another replica's reservation
made afterwards can lower it slightly. Short quotas keep the policy below.

`rate_limit` and `quota` policies each accept `on_store_error: allow | deny`
(default `allow`), independently for subject and organization checks. Attribute
selections inherit the selected policy's setting; implicit default rate and
attribute-only quota checks use `allow`. Each check uses `ingress.timeout` as
its store deadline. Only backend errors and that deadline may fail open; unknown
or incompatible limits and invalid attributes still return `500`. Other checks
on the route continue, including authentication and access control. Failed-open
checks emit no limit headers; successful checks still report their own allowance.

```yaml
ingress:
  limit: ingress
  timeout: 250ms
  on_store_error: allow
limits:
  billing:
    strategy: quota_tracker
    params:
      limit: 100000
      period: month
      timezone: Europe/Rome
http:
  policies:
    api-keys:
      kind: auth
      strategies: [api_key]
    api-rate:
      kind: rate_limit
      limit: default
      on_store_error: allow
    billing-quota:
      kind: quota
      limit: billing
      on_store_error: deny
```

A router that applies `billing-quota` must also list an auth policy such as
`api-keys`.

`stargate.limits.store_errors` counts every failed traffic store check with bounded
labels `stargate.point` (`gateway_ingress`, `iam_ingress`, `admin_principal`, `rate_limit`,
`quota`) and `stargate.outcome` (`allowed`, `denied`). Each point emits a warning when
it becomes degraded, with at least 60 seconds between warnings for that point.
A subsequent successful check (including a valid limit denial) emits one recovery
info event only if a warning was emitted for that episode. Repeated failures and
rapid alternation between failures and successes do not flood warning/info logs.
Backend causes remain available at debug level; they are not returned to clients.
Clock failures are internal `500 system.internal` errors, never configuration
errors or fail-open events. The indicators persist across configuration reloads.

`/admin/health` exposes both the aggregate and per-point diagnostic flags:

```json
{
  "limits": {
    "storeDegraded": true,
    "points": {
      "gateway_ingress": false,
      "iam_ingress": false,
      "admin_principal": false,
      "rate_limit": false,
      "quota": true
    }
  }
}
```

A point is degraded only if its last store error was less than 60 seconds ago
without a subsequent successful check. A quiet point therefore expires without
needing another request. These flags describe recent check failures; their expiry
does not assert Redis is healthy. The separate Redis dependency check still reports
its current health, even while no traffic exercises a particular limiter point.

Ingress, resource rate/quota, and IAM/admin `429` responses emit `Retry-After`
as nonnegative decimal seconds, following
[RFC 9110 §10.2.3](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3).
Any fractional second rounds upward: `0s` → `0`, `500ms` → `1`, `1.001s` → `2`,
and `60s` → `60`. If the limiter supplies no retry duration, the delay is `60`
seconds. The response keeps its applicable `X-RateLimit-*` or `X-Quota-*` headers.
`503` responses, including gateway overload, retain a `10`-second `Retry-After`.
Configuration durations continue to use their normal unit-bearing format.

Selected subject and organization override names are validated against the
request's pinned runtime before any resource rate or quota bucket is charged.
Unknown names, incompatible strategies, and malformed selected attributes return
`500 gateway.limit_configuration_invalid`; the request cannot substitute a more
permissive default. Diagnostics include the policy type, scope, and a limit name
truncated to 64 Unicode characters (or the invalid attribute field); names never
become metric labels. Ingress remains the earlier, independent admission gate.

Quota is intentionally absent when neither the route nor subject selects it.
Missing or `null` override attributes leave policy selection unchanged; other
attribute types are invalid. An org check with `on_missing: skip` and no org
context is explicitly skipped. These cases do not perform a failed lookup or
manufacture an allowed decision. Valid names retain their existing independent
state namespaces and selection precedence.

Admin user, invitation, API key, service account, and organization attribute
writes reject unknown or incompatible names with `400 request.invalid` and an
`attrs.*` field parameter.
Runtime validation still applies to stored/session overrides: after a reload
removes an attribute-referenced limit, new requests fail while requests already
in flight keep their valid pinned runtime. Organization cache failures retry the
DB; a DB failure returns `503 gateway.organization_limits_unavailable` with
`Retry-After: 10`, even with `on_store_error: allow`, instead of discarding stored overrides and
using a potentially more permissive route default.

The per-request cost is a property of the **route**, not the policy: routers
accept a `quota_cost` (default `1`) that says how many quota units one request
on that route consumes. It charges every quota bucket that applies — the
attached `quota` policies of any scope and the subject's `attrs.quota` — so an
expensive endpoint burns more of the same shared allowance:

```yaml
http:
  policies:
    daily-quota:
      kind: quota
      limit: daily
  routers:
    process-image:
      match:
        path:
          exact: /process_image
      service: images
      policies: [daily-quota]
      quota_cost: 5
    api:
      match:
        path:
          prefix: /
      service: api
      policies: [daily-quota]   # same bucket, cost 1
```

Setting `cost` on a `quota` policy is a compile error pointing at `quota_cost`.

### Org-scoped limits

`rate_limit` and `quota` policies accept a `scope` (default `subject`). With
`scope: org` the check consumes the bucket of the subject's active
organization (`{org:<org_id>}:rate:<limit name>` /
`{org:<org_id>}:quota:<limit name>`, under the state-key schema in
`docs/redis-keys.md`), shared by every member and org-bound API key acting in
it. A router may carry one rate limit
and one quota **per scope**, so subject and org limits enforce side by side:

```yaml
http:
  policies:
    subject-burst:
      kind: rate_limit
      limit: default
    org-burst:
      kind: rate_limit
      limit: org-default
      scope: org
      on_missing: skip
    org-monthly:
      kind: quota
      limit: org-monthly
      scope: org
  routers:
    api:
      match:
        path:
          prefix: /api
      service: api
      policies: [auth, subject-burst, org-burst, org-monthly]
```

`on_missing` (valid only with `scope: org`) controls what happens when the
subject has no organization:

- `skip` (default): the org check is skipped; subject-scoped checks still
  apply.
- `ip_fallback`: the org limit is applied keyed by the client network instead
  (the IPv4 address or the listener's IPv6 prefix).
- `deny`: the request is rejected with `403` — the route requires an org
  context.

Organizations override the policy's limit name the same way subjects do:
`organizations.attrs.rate_limit` / `organizations.attrs.quota` name a
configured limit spec and apply to `scope: org` checks for that org (e.g. an
enterprise org sets `attrs: { rate_limit: "org-premium" }`). The gateway
caches this subset of org attrs for ~60s; admin org updates invalidate the
cache so changes take effect on the next request.

Org checks run before subject checks. With consume-on-check strategies an
earlier bucket may be charged for a request a later check rejects — accepted
imprecision.

Response headers report the check closest to exhaustion, and
`x-ratelimit-scope` / `x-quota-scope` say which scope that was
(`org`, `subject`, or `ip` for `ip_fallback` checks). Denials carry the same
headers for the check that rejected.

`kind: access_control` points at resources evaluated by the ACE policy document
(`.stargate/policies`). The gateway config decides where a check applies; the
ACE document decides which subjects may access that resource.

Example ACE rules:

```text
# @id reports-read-admin
# @description Admins can read financial reports
ALLOW user FOR "financial_reports:READ" WHEN user.role == "admin";

# @id reports-read-analyst
ALLOW user FOR "financial_reports:READ" WHEN user.role == "analyst";
```

Subjects acting in an organization additionally expose the org context of
their session or key binding:

- `user.org_id` / `user.org_role` — the active org of the user session and
  the user's membership role in it (convention: `owner` | `admin` |
  `member`).
- `api_key.org_id` — the org a user API key is bound to, or the owning
  service account's org.

These come from the validated membership, not from subject attrs (an attr
of the same name cannot shadow them), and are absent for org-less
subjects. Keep resource names global and express org scoping in
conditions:

```text
# @id reports-org-admins
ALLOW user FOR "reports:READ" WHEN user.org_role == "admin" OR user.org_role == "owner";

# @id billing-single-org
ALLOW user FOR "billing" WHEN user.org_id == "01H8XYZ..." AND user.org_role == "owner";

# @id ingest-org-bound-keys
ALLOW api_key FOR "ingest" WHEN api_key.org_id == "01H8XYZ...";
```

The admin rule APIs manage the database policy document:

- `GET /admin/access-control/rules`
- `PUT /admin/access-control/rules`
- `POST /admin/access-control/rules/validate`
- `POST /admin/access-control/rules/evaluate`
- `POST /admin/access-control/capabilities/evaluate`

The capability evaluator answers which ACE capabilities a hypothetical actor
has under supplied attributes and request context. It enumerates only resource
names declared in the active in-memory snapshot compiled from the ACE policy
document; it does not inspect or intersect gateway routers, services, or
access-control policy references. The console exposes it under **Access Control
Policies → Capabilities**.

```json
{
  "subject": "user",
  "attrs": {
    "role": "analyst",
    "department": "finance"
  },
  "orgId": "01J...",
  "orgRole": "member",
  "env": {
    "countryCode": "IT",
    "ipAddress": "203.0.113.10",
    "date": "2026-09-20",
    "time": "14:30:00"
  }
}
```

Top-level attributes are exposed under the subject namespace (`user.role` or
`api_key.role`). Organization fields are applied after attributes, so an
attribute cannot spoof `user.org_id`, `user.org_role`, or `api_key.org_id`.
Environment fields use the same `env.*` names and date/time normalization as
gateway evaluation.

The response groups allowed concrete actions by resource and separately reports
whether action-less evaluation is allowed:

```json
{
  "revision": "sha256:...",
  "capabilities": [
    {
      "resource": "financial_reports",
      "unscopedAllowed": false,
      "actions": ["READ"]
    }
  ]
}
```

Resources with no allowed action and no action-less grant are omitted. Results
use ACE's normal default-deny and explicit-deny precedence. The revision hashes
the exact policy document used for the evaluation. This endpoint is a policy
simulation from caller-supplied attributes; it does not load or verify a
persisted user or API key.

Both evaluation endpoints use the same immutable in-memory policy snapshot as
gateway authorization. They do not read the database or parse the policy document per request.
The snapshot atomically pairs the parsed engine with its revision, so an
evaluation and the revision returned or propagated for it cannot come from
different activations. Submitted documents are strictly parsed before saving; an
invalid document leaves the previous snapshot active.

`PUT` requires the current `sha256:*` revision returned by `GET`, validates the
whole document strictly, and saves a new database version with its audit event in
one transaction. `GET` and `PUT` include `version`, `updatedAt` and `updatedBy`
alongside the revision and parsed rules, matching gateway document metadata.
A stale revision returns `409 access_control.revision_conflict`. Both Console
editors preserve the draft, fetch the latest document separately and show its
version, update time and actor. Reload explicitly discards the draft; Overwrite
saves that draft against the latest revision. A further conflict requires a new
explicit choice.
The live ACE snapshot is published immediately on the receiving replica and propagates
to cluster peers through the same notification and periodic-check mechanism as the gateway document.

## Full Routing Example

```yaml
schema: stargate/v1

ingress:
  limit: ingress
  timeout: 250ms

limits:
  ingress:
    strategy: gcra
    params:
      max_burst: 600
      replenish_1_per: 5ms
  default:
    strategy: gcra
    params:
      max_burst: 1000
      replenish_1_per: 100ms

http:
  upstreams:
    reports-v1:
      targets:
        - url: http://reports-v1:8080
    reports-v2:
      targets:
        - url: http://reports-v2:8080
    staging:
      targets:
        - url: http://reports-staging:8080
    shadow:
      targets:
        - url: http://reports-shadow:8080

  services:
    reports-v1:
      kind: load_balancer
      upstream: reports-v1
    reports-v2:
      kind: load_balancer
      upstream: reports-v2
    staging:
      kind: load_balancer
      upstream: staging
    shadow:
      kind: load_balancer
      upstream: shadow
    reports-v2-resilient:
      kind: failover
      # Status and transport retries require an eligible idempotent method.
      service: reports-v2
      failovers: [reports-v1]
      on_status: [503]
    reports-v2-mirrored:
      kind: mirror
      service: reports-v2-resilient
      mirrors:
        - service: shadow
          percent: 25
    not-found:
      kind: direct_response
      status: 404
      body:
        json:
          code: ROUTE_NOT_FOUND

  middlewares:
    strip-api:
      kind: strip_prefix
      prefixes: [/api]
    legacy-rewrite:
      kind: replace_path_regex
      pattern: ^/api/legacy/(.*)$
      replacement: /v2/$1

  policies:
    auth:
      kind: auth
      strategies: [jwt, api_key]
    default-rate:
      kind: rate_limit
      limit: default

  routers:
    reports-v2-by-header:
      priority: 1000
      match:
        all:
          - path:
              prefix: /api/reports
          - header:
              name: x-version
              eq: v2
      service: reports-v2-mirrored
      middlewares: [strip-api]
      policies: [auth, default-rate]

    reports-preview:
      priority: 900
      match:
        all:
          - path:
              prefix: /api/reports
          - query:
              name: preview
              eq: "true"
      service: staging
      middlewares: [strip-api]
      policies: [auth]

    legacy-reports:
      priority: 800
      match:
        path:
          regex: ^/api/legacy/.+$
      service: reports-v2
      middlewares: [legacy-rewrite]

    fallback:
      priority: -1000
      match:
        path:
          prefix: /
      service: not-found
```
