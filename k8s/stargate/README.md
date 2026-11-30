# Stargate Helm chart

This chart deploys Stargate in one of two explicit profiles:

- `edge`: one replica, SQLite and in-memory state, with a dynamically
  provisioned PVC.
- `cluster`: horizontally scalable PostgreSQL and Redis state, without local
  persistence.

Chart `0.2.0` targets Kubernetes 1.25 or newer.

## Image requirements

The image profile is selected at build time and must match
`deployment.mode`:

```bash
docker build --build-arg STARGATE_PROFILE=edge -t stargate:edge .
docker build --build-arg STARGATE_PROFILE=cluster -t stargate:cluster .
```

The repository Dockerfile uses UID/GID `10001`. The chart enforces that
identity, `runAsNonRoot`, a read-only root filesystem, seccomp
`RuntimeDefault`, no privilege escalation, and no Linux capabilities.

## Edge quick start

The default values create one PVC from the cluster's default StorageClass:

```bash
helm upgrade --install stargate ./k8s/stargate \
  --namespace identity \
  --create-namespace \
  --set image.repository=registry.example.com/stargate \
  --set image.tag=edge
```

The seed init container copies the image-bundled Console, Auth UI, and mail
templates into the claim before Stargate starts. The Deployment uses
`Recreate`, preventing two edge processes from sharing SQLite during an
upgrade.

Use `persistence.existingClaim` to reuse a claim. Do not mount an empty claim
over `/app/.stargate` without `persistence.seed.enabled=true`, or the bundled
applications will be hidden.

`persistence.mountPath` (default `/app/.stargate`) is the writable data
directory (`DATA_PATH`): the SQLite database and the `memory.bin` snapshot live
there, while the gateway and policy seeds stay on the read-only
`gatewayConfig.mountPath`. A custom path, for example `/app/data`, is mounted
into the pod together with the constant `/app/.stargate` path used by the
bundled applications, email templates, and signing keys. Both mounts use the
same claim. The chart rejects a `persistence.mountPath` that is equal to,
nested in, or a parent of `gatewayConfig.mountPath`, or, when the internal
context is enabled, of `internalContext.mountPath`, because the writable data
volume must not overlap those read-only mounts.

## Production cluster deployment

For a production deployment behind Traefik, layer [values-production.yaml](values-production.yaml)
over [values-traefik.yaml](values-traefik.yaml) and work through the
[production checklist](../../docs/production-checklist.md). The overlay verifies
PostgreSQL and Redis certificates, requires MFA for super-admins, enables the admin
allow-list and the migration Job, and spreads three replicas across nodes. A
`topologySpreadConstraints` entry without `labelSelector` receives this release's
server pod selector.

For a minimal cluster without Traefik, start from [values-cluster.yaml](values-cluster.yaml):

```bash
helm lint ./k8s/stargate -f ./k8s/stargate/values-cluster.yaml
helm upgrade --install stargate ./k8s/stargate \
  --namespace identity \
  --create-namespace \
  --values ./k8s/stargate/values-cluster.yaml \
  --atomic \
  --timeout 10m
```

Before installing, create the runtime Secret and the first
[JWT signing key](#jwt-signing-keys) Secret:

```yaml
apiVersion: v1
kind: Secret
metadata:
  name: stargate-runtime
  namespace: identity
type: Opaque
stringData:
  POSTGRES_PASSWORD: replace-me
  REDIS_URL: rediss://redis.example:6379
  REDIS_USERNAME: stargate
  REDIS_PASSWORD: replace-me
  EMAIL_OTP_PEPPER: replace-with-a-long-random-value
```

`POSTGRES_ENDPOINT`, `POSTGRES_DATABASE`, and `POSTGRES_USERNAME` may be placed
in `runtimeConfig.data`, as the example does, or in the Secret. An existing
runtime Secret must provide every cluster setting not present in the runtime
ConfigMap.

Prefer an external secret controller or a separately managed Secret in
production. `runtimeSecret.stringData` is intended for development because its
values are stored in Helm release history.

For existing runtime Secrets and runtime ConfigMaps, set the corresponding
`rolloutToken` to a non-secret version or revision that changes with the object.
Chart-owned runtime settings receive automatic checksums. Gateway seed files do
not use a rollout token or Deployment checksum; their import is described below. Terraform can use a Secret's
`metadata.resource_version`; external-secret deployments can use their
controller's restart integration.

## Managed PostgreSQL and TLS

Provision the target database separately when the application role has no
`CREATEDB` privilege or cannot connect to the `postgres` maintenance database.
Set `POSTGRES_CREATE_DATABASE` to `"false"`; schema migrations still run on the
target database. With the default `"true"`, Stargate creates a missing database
using the same credentials and TLS settings as its main pool. Concurrent creation
is accepted only after a new query confirms that the requested database exists.

`POSTGRES_ENDPOINT` accepts `host`, `host:port`, `[ipv6]`, or `[ipv6]:port`, with
default port 5432. Credentials are separate fields: store `POSTGRES_PASSWORD` in
the runtime Secret exactly as supplied, without URL encoding.

`POSTGRES_SSLMODE` accepts `disable`, `prefer` (default), `require`, `verify-ca`,
or `verify-full`. Use `verify-full` to verify both the certificate chain and the
server hostname. For a private CA, mount its PEM certificate read-only and set
`POSTGRES_SSLROOTCERT` to that path:

```yaml
runtimeConfig:
  data:
    POSTGRES_ENDPOINT: postgres.managed.example:5432
    POSTGRES_DATABASE: stargate
    POSTGRES_USERNAME: stargate
    POSTGRES_CREATE_DATABASE: "false"
    POSTGRES_SSLMODE: verify-full
    POSTGRES_SSLROOTCERT: /etc/stargate/postgres/ca.pem
extraVolumes:
  - name: postgres-ca
    configMap:
      name: postgres-ca
extraVolumeMounts:
  - name: postgres-ca
    mountPath: /etc/stargate/postgres
    readOnly: true
```

Create `postgres-ca` with a `ca.pem` key. Mount the CA at the same path in every
CLI process or Job using these settings. Chart `extraVolumes` and
`extraVolumeMounts` apply to the Deployment, migration Job, bootstrap hook and
configuration-import hook. Bootstrap keeps its edge PVC mount and config import
keeps the gateway seed mount alongside the additional mounts. Supply the shared
TLS settings through `runtimeConfig.data` or the runtime Secret so these CLI
processes use the same CA path without weakening certificate verification.

## Redis state namespace

Every state key already starts with the built-in schema root `stargate:v1:` and
carries an entity hash tag; restrict the Redis user with
`ACL SETUSER ... ~stargate:v1:* ~audit.raw`. `REDIS_KEY_PREFIX` (default empty)
adds a literal prefix before that root, for sharing one Redis instance between
deployments; include its trailing colon and use `~<prefix>stargate:v1:*` in the
ACL. Braces are rejected in the prefix (they would become the Cluster hash tag
and collapse every key into one slot). `AUDIT_REDIS_STREAM` remains a separate, explicit name (`audit.raw` by
default) outside the schema. The first rollout of the `stargate:v1:` schema
starts with empty state: every session signs in again and limiter counters
restart, with no migration. Later changes to the schema version or the prefix
hide existing sessions, revocations and counters in the same way; coordinate
draining across every replica. The full key table and cluster-slot rules are in
`docs/redis-keys.md`.

The local ACL smoke test builds a fresh synthetic database and verifies login,
refresh rotation, session revocation, gateway admission/rate limiting, all three
Lua limiter strategies, store operations and the audit relay with a protected
consumer group. Run it after `cargo build --features cluster`:

```bash
python3 benches/scripts/test_redis_prefix.py \
  --redis-image <local-redis-image-digest> \
  --postgres-image <local-postgres-image-digest>
```

Use Redis 7.4+ or Valkey 9.0+ for hash field expiry. The disposable services bind only to
localhost and are removed on exit. The test creates the exact ACL
`~tenant:stargate:v1:* ~audit.raw +@all -@admin -@dangerous` (the server runs
with `REDIS_KEY_PREFIX=tenant:`), verifies an empty ACL failure log and checks
that every state key has the operator prefix and schema root while `audit.raw`
does not. `benches/scripts/test_redis_cluster.py` runs the store and limiter
suites on a disposable 3+3 cluster under the same prefix. Its observer uses the
fixture's admin connection for diagnostics only.

Observed application commands: `AUTH`, `HELLO`, `CLIENT SETINFO`, `COMMAND INFO`, `PING`, `GET`,
`SET`, `SETEX`, `DEL`, `EXISTS`, `MGET`, `HSET`, `HGET`, `HDEL`, `HEXISTS`,
`HGETALL`, `HKEYS`, `HVALS`, `HLEN`, `HEXPIRE`, `INCRBY`, `DECRBY`, `EXPIRE`,
`TTL`, `SCRIPT LOAD`, `EVALSHA`, `TIME`, `XADD`, `XLEN`, `XINFO GROUPS`,
`XPENDING`, `XRANGE`, `XTRIM`. No additional command grants were needed for the
smoke test. `ACL LOG`, `CONFIG RESETSTAT`, `INFO`, `KEYS` and fixture setup/removal
are observer operations, not permissions required by Stargate.

## Redis TLS and availability

Set `REDIS_URL` to a `rediss://` endpoint to verify the server certificate
and hostname using public CA roots. For a private CA, mount a PEM bundle and
set `REDIS_CA_FILE` to its path; this bundle replaces the public roots. An
unreadable or invalid CA file stops startup. Setting `REDIS_CA_FILE` with a
`redis://` URL stops startup with `REDIS_CA_FILE requires a rediss:// REDIS_URL`.
TLS verification cannot be disabled.

Provide ACL credentials as `REDIS_USERNAME` and `REDIS_PASSWORD` in the runtime
Secret, without URL encoding. Alternatively, put them in the URL; using both
sources stops startup. The same connection settings apply to the state store,
rate limiters, and audit relay.

Stargate starts with a lazy pool. Each connection checks `COMMAND INFO HEXPIRE`
before it can serve state, limits or audit commands. Use Redis 7.4+ or Valkey
9.0+ and allow `COMMAND INFO` in the ACL. When Redis cannot be reached, SQL still
controls readiness. See [Health and readiness probes](../../docs/health-probes.md).

Use one stable endpoint for the Redis primary, such as a managed service or an
operator-managed Service, or set `REDIS_MODE=cluster` and list Redis Cluster
seed nodes in `REDIS_URL`, comma-separated. See
[Redis topologies](../../docs/redis-topologies.md), which also covers
`REDIS_CONNECT_TIMEOUT_MS` (default `250`). Stargate does not perform Sentinel
discovery. Set `REDIS_WAIT_REPLICAS` (default `0`) to require acknowledgment
from that many replicas for logout, revocations, and invalidation of a revoked
API key's cached subject. Grant `WAIT` and `EVAL` when this is enabled.
`REDIS_WAIT_TIMEOUT_MS` defaults to `250` and must be positive.
`REDIS_WAIT_FAIL_ON_TIMEOUT` defaults to `true` and returns an error on a
shortfall. With `false`, Stargate logs a warning and reports success. Both
outcomes increment `stargate.store.redis.replication_timeouts`. A write can
already have reached the primary when the request returns an error.
Acknowledgment confirms receipt by replicas, with durability depending on
the Redis persistence and promotion configuration.
[Redis WAIT reference](https://redis.io/docs/latest/commands/wait/).

## Multiple public hosts

When an ingress forwards both `identity.example.com` and `api.example.com` to
Stargate, enable the [Traefik integration](#traefik-in-front) below,
which manages `IAM_HOSTS` from `traefik.identityHost` plus `traefik.internalIamHosts`. With another ingress
controller, put `IAM_HOSTS: identity.example.com` in `runtimeConfig.data` and set
`JWT_ISSUER` (or `OAUTH_BASE_URL`) to the public identity URL. The public base URL
host must appear in `IAM_HOSTS`, or startup fails. The comma-separated list accepts
exact hostnames only, without schemes, ports, paths, or wildcards; comparisons
ignore case and the request port.

IAM APIs, docs, and hosted apps are served on the identity host. Requests on the
API host go directly to gateway routing, including paths such as `/docs` and
`/admin/me`. `/livez` and `/readyz` stay available on every host for kubelet probes.
Leaving `IAM_HOSTS` unset or empty keeps IAM routes available on every host.
Ingress host rules must forward each intended hostname to the Service.

## Traefik in front

Traffic limits fail open on store errors/timeouts by default. Configure a
Traefik rate-limit middleware as a safety net for Redis outages: the distributed
per-IP allowance is then unavailable. `ingress.on_store_error: deny` retains
fail-closed admission (including IAM and admin principal limits); individual
rate/quota policies can choose `deny` independently. These are gateway document
settings, editable through the Console, rather than Helm runtime environment keys.

Traefik terminates public TLS and forwards both identity and API hosts to the
same Stargate Service. Each replica dispatches identity-host requests through
IAM and other hosts through gateway routing:

```mermaid
flowchart LR
    Clients -->|HTTPS| Traefik
    Traefik -->|identity and API hosts| Service[Stargate Service]
    Service --> Replicas[Three Stargate replicas]
    Replicas -->|identity host| IAM[IAM, login, Console]
    Replicas -->|API hosts| Gateway[Gateway routes]
```

Install Traefik v3 and its `traefik.io/v1alpha1` CRDs first. This chart creates
an `IngressRoute` when `traefik.enabled=true`; it rejects enabling the standard
`ingress.enabled` at the same time. Minimal routing overrides are:

```yaml
traefik:
  enabled: true
  identityHost: identity.example.com
  apiHosts: [api.example.com]
  tls:
    secretName: stargate-tls
trustedProxies:
  - 10.42.0.0/16 # Replace with the real Traefik peer network.
runtimeConfig:
  data:
    JWT_ISSUER: https://identity.example.com
    OAUTH_BASE_URL: https://identity.example.com
```

The TLS Secret belongs in Stargate's namespace and must cover every configured
host. Alternatively clear `secretName` and set `traefik.tls.certResolver` to a
resolver configured in Traefik. With neither selected, `tls: {}` uses Traefik's
default certificate configuration. Ordinary routes use HTTP to Stargate; setting
For direct IAM calls from explicitly authorized in-cluster workloads, add the
Service DNS names they use to `traefik.internalIamHosts`:

```yaml
traefik:
  internalIamHosts:
    - stargate.identity.svc.cluster.local
```

The identity hostname is always retained in `IAM_HOSTS`; the additional list is
empty by default and requires `traefik.enabled=true`. Entries must be plain
hostnames, without wildcards, schemes, paths, query strings, or ports. Empty
names and duplicates (case-insensitive, ignoring a trailing dot), including overlaps with identity/API
hosts, are rejected. Internal names are emitted in lowercase with the trailing
DNS dot removed, matching request-host comparison. These names do not add
public IngressRoute rules or NetworkPolicy exceptions. Allow only the intended
namespace and Pod selectors in your network policy, and use narrowly scoped
admin credentials for internal callers. ConfigMap/extraEnv overrides of the
managed `IAM_HOSTS` remain rejected.

`traefik.grpc.enabled=true` adds a higher-priority `HeaderRegexp` route for each
API host in `traefik.apiHosts` using h2c. The identity host keeps its ordinary
HTTP route; IAM errors there use JSON. WebSocket upgrades continue through the ordinary HTTP routes.
These are [Traefik IngressRoute options](https://doc.traefik.io/traefik/v3.3/reference/routing-configuration/kubernetes/crd/http/ingressroute/).
For gRPC, enable `traefik.grpc.enabled` and configure Stargate's gRPC upstreams
with `transport.protocols: [http2]`. See [gRPC routes, deadlines, and health
checks](../../docs/config-v1.md#grpc).

Use [values-traefik.yaml](values-traefik.yaml) for the complete three-replica
cluster example. Before installing, adapt the image, hosts, real pod CIDRs,
backend namespaces, and NetworkPolicy selectors/ports, and provision the runtime,
shared JWT, and TLS Secrets. See [cluster deployment](#production-cluster-deployment)
and [JWT keys](#jwt-signing-keys). Then:

```bash
helm lint ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml
helm template stargate ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml
helm upgrade --install stargate ./k8s/stargate \
  --namespace identity --create-namespace \
  --values ./k8s/stargate/values-traefik.yaml --atomic --timeout 10m
```

The example enables a NetworkPolicy whose ingress peer combines the
`kube-system` namespace selector and the Traefik pod selector in the same peer.
Egress is limited to DNS, PostgreSQL, Redis, SMTP, OTLP, and backend namespaces.
Use a network-policy-enforcing CNI and adapt these rules for managed services,
NodeLocal DNS, external OAuth/JWKS, and additional upstreams. Keep backend ingress
policies restricted to Stargate as well. The gateway ConfigMap is only a seed;
later edits use the database-backed admin API or CLI, as described under
[gateway configuration](#gateway-configuration).

To restrict the identity host's admin API and Console, enable the Traefik IP
allow-list and replace these example ranges with the addresses administrators
use from their browsers (for example, their VPN or corporate network):

```yaml
traefik:
  adminAllowList:
    enabled: true
    sourceRange: [203.0.113.0/24, 2001:db8::/32]
    ipStrategyDepth: 0
```

The allow-list is disabled by default. When enabled, it requires a nonempty list
of valid IP addresses or CIDRs. The Console calls `/admin/*` from the browser;
allowing only server addresses will not allow administrators to use it. The
canonical login paths `/auth` and `/oauth` remain public. The protected route has
priority over the ordinary and gRPC routes. The public identity routes exclude
the protected paths, so a missing or invalid middleware cannot expose them by
falling through to a public route.

The route also applies the allow-list to potentially ambiguous identity-host paths:
those containing repeated slashes, percent escapes or dot segments, and
case-insensitive variants of the protected prefixes. Use canonical paths for
public endpoints. Keep Traefik's path sanitization enabled and use Traefik 3.4.1
or later; see [Traefik's path handling](https://doc.traefik.io/traefik/v3.6/security/request-path/).
If `CONSOLE_APP_BASE_PATH` is changed, protect that additional path separately.
The middleware covers requests through this IngressRoute only: restrict direct
Service access and any other ingress routes, for example with the NetworkPolicy
in `values-traefik.yaml`.

With `ipStrategyDepth: 0`, Traefik checks the connecting peer's address. A
positive depth selects an address from `X-Forwarded-For`, counting from the
right; set it for the actual proxy chain and configure Traefik's own trusted
forwarded-header peers so clients cannot forge that chain. This setting is
separate from Stargate's `trustedProxies`. A depth beyond the available chain
does not select an address. Verify access from both permitted and other networks
after deployment. See [Traefik's IP allow-list](https://doc.traefik.io/traefik/v3.5/reference/routing-configuration/http/middlewares/ipallowlist/).

Preserve the real client IP on **Traefik's** public Service with
`externalTrafficPolicy: Local`, and set Stargate's `trustedProxies` to the actual
Traefik peer CIDRs. Local traffic policy requires traffic to reach nodes with
local Traefik endpoints. On k3s, merge the following into the existing
`HelmChartConfig` named `traefik` in `kube-system`, or create it if absent; do not
edit k3s's generated Traefik manifest. See [k3s networking](https://docs.k3s.io/networking/networking-services#traefik-ingress-controller)
and the [Traefik chart's Service settings](https://github.com/traefik/traefik-helm-chart/blob/master/traefik/values.yaml).

```yaml
apiVersion: helm.cattle.io/v1
kind: HelmChartConfig
metadata:
  name: traefik
  namespace: kube-system
spec:
  valuesContent: |-
    service:
      spec:
        externalTrafficPolicy: Local
    additionalArguments:
      - --entrypoints.websecure.transport.respondingtimeouts.readtimeout=600s
      - --entrypoints.websecure.transport.respondingtimeouts.writetimeout=0s
      - --serverstransport.forwardingtimeouts.responseheadertimeout=35s
```

These timeout values are examples, not deployment defaults. Traefik v3's
`entryPoints.<name>.transport.respondingTimeouts.readTimeout` defaults to 60s and
covers the full incoming request body; increase it for long uploads. Keep
`writeTimeout` suitable for streams. See [entryPoint timeouts](https://doc.traefik.io/traefik/v3.0/routing/entrypoints/#respondingtimeouts).
Align `serversTransport.forwardingTimeouts.responseHeaderTimeout` with the
Stargate request/header budgets in [config v1](../../docs/config-v1.md#runtime-deadlines-and-resource-budgets),
including processing before headers; it does not bound the response body.
Traefik's default is 0s (no header timeout). The example 35s is above Stargate's
default 30s upstream-header budget; adjust both for the actual workload. See
[forwarding timeout semantics](https://doc.traefik.io/traefik/v3.0/routing/services/#forwardingtimeouts).

For Stargate upstream targets pointing to a backend Service ClusterIP, set
`transport.protocols: [http1]`, as the example gateway seed does. A TCP connection
is assigned to one backend pod; multiplexing requests on a persistent HTTP/2
connection concentrates them on that pod. HTTP/1.1 permits distribution across
the client's connection pool. This follows [Kubernetes Service proxy behavior](https://kubernetes.io/docs/reference/networking/virtual-ips/#proxy-mode-iptables).

To provision the optional internal-context signer, generate material explicitly
and create its Secret in the release namespace:

```bash
stargate internal-context generate-key --output-dir ./internal-context --kid gateway-2026-10
kubectl -n identity create secret generic stargate-internal-context \
  --from-file=private.pem=./internal-context/private.pem \
  --from-file=jwks.json=./internal-context/jwks.json
```

```yaml
internalContext:
  enabled: true
  existingSecret: stargate-internal-context
  issuer: https://identity.example.com
  kid: gateway-2026-10
```

The chart mounts only `private.pem` and `jwks.json` read-only at
`internalContext.mountPath` and sets the four signer path/issuer/kid variables.
Keep the private key out of values and ConfigMaps. Restart replicas after
replacing external key material; see [internal-context operations](../../docs/internal-context-operations.md)
for consumer trust and rotation. Add `internal_context.audience` to selected
gateway upstreams when they should receive signed context.

In-cluster consumers retrieve the public internal-context JWKS through Traefik
at `https://identity.example.com/.well-known/stargate-context-jwks.json`, using
the configured public identity hostname. Resolve it to Traefik with cluster
DNS or pod `hostAliases`, and trust the endpoint's CA. Retain the hostname for
TLS verification and the HTTP Host header. Do not use Stargate's Service URL
or allow backend pods through its Traefik-only NetworkPolicy: that would also
permit direct access around the admin IP allow-list. See the
[consumer guide](../../docs/internal-context-consumer-guide.md).

## JWT signing keys

Stargate signs access, refresh, and ID tokens with the keys in
`.stargate/jwks/keys/<kid>/`; relying parties verify them through
`/.well-known/jwks.json`, and OpenID Connect requires RS256 ID tokens.

- **Edge** keeps the keyring on the PVC. The first start generates an RS256
  key (`stargate-current`).
- **Cluster** replicas share no filesystem, so each key is a Secret listed in
  `jwt.keys` and mounted read-only at `.stargate/jwks/keys/<kid>/`. The chart
  sets `JWT_KID` from `jwt.activeKid` and `JWT_ID_TOKEN_KID` from
  `jwt.idTokenKid`.

Create a key with the image's CLI (it needs no database) and store it as a
Secret holding `private.pem`, `public.pem`, and `alg`:

```bash
mkdir -p jwks
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD/jwks:/jwks" \
  ghcr.io/alessioforte/stargate:0.1.0 \
  /bin/server jwt generate-key --kid stargate-2026-10 --jwks-dir /jwks

kubectl -n identity create secret generic stargate-jwt-2026-10 \
  --from-file=jwks/keys/stargate-2026-10/
```

```yaml
jwt:
  activeKid: stargate-2026-10
  keys:
    - kid: stargate-2026-10
      secretName: stargate-jwt-2026-10
```

The `jwks/` directory holds private keys: delete it once the Secrets exist.

Rotate with one `helm upgrade` per step; every replica loads the same keys:

1. Create `stargate-2026-11` and its Secret the same way and append it to
   `jwt.keys`. Stargate publishes it and keeps signing with the current key.
2. Once relying parties have refreshed their JWKS caches (at least
   `JWKS_CACHE_MAX_AGE_SECS`, default 300 seconds), set
   `jwt.activeKid: stargate-2026-11`. Tokens signed by the old key stay valid.
3. After the longest token lifetime (`JWT_REFRESH_EXP`, default one day),
   remove the old entry from `jwt.keys` and delete its Secret.

Each Secret holds one key and is never edited, so every key change alters the
pod template and rolls out. A retired key's Secret may keep only `public.pem`.

With an ES256 active key, also create an RS256 key with `--id-token`, list it
in `jwt.keys`, and set `jwt.idTokenKid`.

HMAC remains available: set `runtimeConfig.data.JWT_ALGORITHM: HS256`, put
`JWT_SECRET` in the runtime Secret, and leave `jwt.activeKid` empty. Relying
parties cannot verify HMAC-signed ID tokens, so also set `jwt.idTokenKid` to an
RS256 key in `jwt.keys`; the install notes warn when it is missing.

On edge, rotate in the pod and restart to publish:

```bash
kubectl -n identity exec deploy/stargate -- /bin/server jwt generate-key --kid stargate-2026-11
kubectl -n identity rollout restart deploy/stargate
```

Then set `jwt.activeKid: stargate-2026-11`, upgrade, and after
`JWT_REFRESH_EXP` remove `.stargate/jwks/keys/stargate-current` in the pod and
restart. `jwt.keys` is cluster-only: a Secret mounted inside the PVC would
leave an empty key directory behind once removed.

## Gateway configuration

Gateway configuration and ACE policies are versioned documents in the database,
managed through the Console, admin API, or `stargate config import`. The ConfigMap
provides read-only seed files at `/etc/stargate`: `config.yaml` and `policies` are
read only when their corresponding database documents do not exist. The gateway
seed is required for an empty database; a missing policy seed means empty rules.
The server never writes these mounted files.

`gatewayConfig.config` must declare `schema: stargate/v1`. The chart rejects
missing/unsupported identifiers, and the server performs full preparation before
activation. For an existing ConfigMap, its keys must match `fileName` and
`policiesFileName` (`policies`). Bind the mandatory ingress limit and retain the
required `default` limit, for example:

```yaml
gatewayConfig:
  config: |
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
          max_burst: 100
          replenish_1_per: 100ms
    http:
      services:
        not-found:
          kind: direct_response
          status: 404
      routers:
        fallback:
          priority: -1000
          match:
            path:
              prefix: /
          service: not-found
  policies: ""
```

Gateway, identity and admin requests each charge the ingress allowance to a
bucket of their plane, per client IP (IPv6: per /64, `IPV6_PREFIX`), before
authentication and routing; authenticated admin principals also charge their own
default bucket.
Probes remain exempt. Set `TRUSTED_PROXIES` to the actual ingress/load-balancer peer
CIDRs so clients behind a trusted proxy retain independent IP allowances.

Changing this ConfigMap does not restart pods or replace database documents.
By default, Console/API edits remain authoritative after Helm upgrades and restarts.
Cluster replicas receive transactional PostgreSQL notifications; both cluster and
edge also check at `CONFIG_SYNC_INTERVAL_SECS` (default 30 seconds).

For cluster GitOps deployments, enable:

```yaml
gatewayConfig:
  importOnUpgrade: true
```

The `post-install,post-upgrade` hook imports both mounted documents through the CLI
using the release image and runtime database settings. It runs after the optional
bootstrap hook (weight 20), retains its last Job for logs, and replaces it on the
next upgrade. Enabling this mode accepts that every Helm upgrade overwrites Console
edits with the mounted files. Unchanged content creates no new version or audit event.
Full TLS/signer preparation happens on each replica, so referenced material must be
mounted there. Capacity changes still require a pod restart.

`importOnUpgrade` is rejected in edge mode: a second pod must not mount the SQLite
ReadWriteOnce PVC. Import inside the existing pod instead, once the updated files
are visible in its ConfigMap mount:

```bash
kubectl exec -n identity deployment/stargate -- /bin/server config import --kind gateway --file /etc/stargate/config.yaml
kubectl exec -n identity deployment/stargate -- /bin/server config import --kind policies --file /etc/stargate/policies
kubectl exec -n identity deployment/stargate -- /bin/server config export --kind gateway > gateway-backup.yaml
```

Edge applies external imports on the next periodic check without restarting. Use
`/admin/health` to inspect active gateway/policy revisions. See [CLI operations](../../docs/cli.md)
and the [configuration reference](../../docs/config-v1.md#database-seed-files-and-admin-updates).

## Database migrations

By default, every process initializes the schema on startup. In cluster mode,
enable the optional migration Job to run migrations before each install or
upgrade, then let the server and other release Jobs verify the schema without
running migrations:

```yaml
migrations:
  job:
    enabled: true
    existingSecret: stargate-migration-credentials
```

Create the optional Secret before installing; its `POSTGRES_USERNAME` and
`POSTGRES_PASSWORD` keys must name a role allowed to apply schema changes. If
`existingSecret` is empty, the Job uses the application credentials. For an
already provisioned database, set `POSTGRES_CREATE_DATABASE: "false"` to avoid
requiring database creation privileges. The application role needs read access
to `_sqlx_migrations` for the schema check. Each embedded migration must be
applied with the matching checksum; a mismatch fails startup and identifies the
modified migration. The chart sets
`DB_MIGRATE_ON_START=false` explicitly in the Deployment, bootstrap Job, and
import Job when migrations are enabled; this takes precedence over `envFrom`,
including external ConfigMaps and Secrets.

The Job and its dedicated copies of chart-created runtime ConfigMaps and Secrets
are pre-install and pre-upgrade hooks. They use the new release's values. An
external runtime ConfigMap or Secret is referenced directly and must exist before
`helm install`; otherwise the Job and Deployment cannot start and report
`CreateContainerConfigError`. An existing migration Secret and any resources referenced
by `extraEnv`, `extraEnvFrom` or `extraVolumes` must already exist before
installation. The Job uses the
namespace's default ServiceAccount without a mounted token. It has distinct
labels from server pods; if the namespace denies egress by default, allow the
Job access to DNS and PostgreSQL separately. A failed Job fails the install or
upgrade before the rollout and leaves existing pods unchanged. Hook resources
may remain after a failed run and are replaced on the next attempt.

During a rolling upgrade, old replicas continue using the upgraded schema.
Migrations must therefore remain compatible with the previous release: add
new structures first and remove old ones in a later release. The Job is
cluster-only; edge applies SQLite migrations at startup.

## Bootstrap the first administrator

Stargate does not create privileged resources during server startup. The
optional hook Job runs the idempotent `admin bootstrap` command after installs
and upgrades.

Create a dedicated Secret:

```yaml
apiVersion: v1
kind: Secret
metadata:
  name: stargate-bootstrap
  namespace: identity
type: Opaque
stringData:
  password: replace-with-the-initial-password
```

Enable the hook:

```yaml
bootstrap:
  enabled: true
  email: admin@example.com
  oauthClientId: stargate_console
  oauthRedirectUri: https://identity.example.com/stargate/auth/callback
  existingSecret: stargate-bootstrap
```

The client ID and redirect URI must match the Console image's
`VITE_OAUTH_CLIENT_ID` and `VITE_OAUTH_REDIRECT_URI` build configuration. When
the Console is served from a different origin than the identity host, set
`CONSOLE_PUBLIC_URL` to that origin and build the image with `VITE_ISSUER_URL`
pointing at the identity host; the identity plane then admits the Console
origin on `/oauth/token`, `/oauth/revoke`, `GET /i18n/{locale}`, and `GET`/`PUT
/account/profile` only. The Job uses different labels
from the server pods and can never be selected by the Service.

## Network and availability controls

- The Service defaults to `ClusterIP`.
- Startup, liveness, and readiness probes are enabled.
- Cluster deployments default to rolling updates; enable
  `podDisruptionBudget`.
- `topologySpreadConstraints`, affinity, tolerations, sidecars, init
  containers, extra volumes, and extra environment sources are configurable.
- `networkPolicy.enabled=true` applies exactly the supplied ingress/egress
  rules. Empty rules deny that traffic direction. Allow DNS, PostgreSQL,
  Redis, SMTP, upstream APIs, telemetry, and ingress-controller traffic as
  required by the architecture.

Startup and liveness probes use `/livez`; readiness and the Helm connection
test use `/readyz`. Readiness checks SQLite in edge mode and PostgreSQL in
cluster mode, with a one-second SQL timeout; Redis does not gate readiness.
The public probes bypass authentication and rate limiting.

When Redis is down, replicas remain ready while SQL is healthy. Traffic limits
use `on_store_error: allow` by default: public routes, static pages, direct
responses, JWKS and SQL-verified API/admin keys remain usable without allowance
headers. Admin-key requests to `/admin/health` return `200` with Redis unhealthy
and `limits.storeDegraded: true`. User sessions, login/OTP/email protection and
OAuth state remain fail-closed. Set `on_store_error: deny` on ingress (also IAM
and admin principal admission) or a rate/quota policy for `503` with
`Retry-After: 10`. Checks recover without restarting. See
[Health and readiness probes](../../docs/health-probes.md) for response contracts
and shutdown behavior. `SERVER_DRAIN_DELAY_SECS` defaults to 5 seconds;
allow room in `terminationGracePeriodSeconds` for that delay, connection
draining, and final persistence hooks. The chart defaults to 40 seconds.

## Features

Sign-up, passwordless login, social sign-in, and the Console are switched with
environment variables ([Features](../../docs/features.md)). Put the switches in
`runtimeConfig.data` and their secrets in the runtime Secret:

```yaml
runtimeConfig:
  data:
    SIGNUP_MODE: open # open, invite (default), or closed
    SIGNUP_ALLOWED_DOMAINS: example.com
    PASSWORDLESS_LOGIN_ENABLED: "true"
    CONSOLE_ENABLED: "false" # the admin API stays available
    GITHUB_OAUTH_CLIENT_ID: Iv1.0123456789abcdef
runtimeSecret:
  existingSecret: stargate-runtime # EMAIL_OTP_PEPPER, GITHUB_OAUTH_CLIENT_SECRET
```

An invalid or contradictory value stops the pod at startup with a message
naming the variable: for example passwordless login without
`EMAIL_OTP_PEPPER`, or a client id without its secret. The container exits
and restarts (`CrashLoopBackOff`); `kubectl logs` shows the reason.

`SMTP_TLS` selects how outgoing email connects: `starttls` (default, required
STARTTLS, never opportunistic), `implicit` (SMTPS on connect), or `none`
(plaintext, only for a trusted local relay such as Mailpit). `none` together
with `SMTP_USERNAME`/`SMTP_PASSWORD` stops the pod at startup rather than
sending credentials in plaintext.

## Configuration ownership

The chart manages these environment variables and rejects duplicates in
`runtimeConfig.data`:

- `POD_NAME` and `POD_NAMESPACE` from the downward API
- `OTEL_RESOURCE_ATTRIBUTES`: `service.instance.id` and `k8s.pod.name` from
  `POD_NAME`, plus `k8s.namespace.name` from `POD_NAMESPACE`
- `STARGATE_RUNTIME_PROFILE`
- `PORT`
- `CONFIG_PATH`
- `CONFIG_FILENAME`
- `DATA_PATH` in edge mode (set `persistence.mountPath`)
- `DB_MIGRATE_ON_START` when `migrations.job.enabled` (set that option)
- `JWT_KID` and `JWT_ID_TOKEN_KID` (set `jwt.activeKid` and `jwt.idTokenKid`)
- `IAM_HOSTS` when `traefik.enabled` (set `traefik.identityHost` and `traefik.internalIamHosts`)
- `TRUSTED_PROXIES` when `trustedProxies` is nonempty (set that list)
- `INTERNAL_CONTEXT_PRIVATE_KEY_PATH` and `INTERNAL_CONTEXT_JWKS_PATH` when
  `internalContext.enabled` (set `internalContext.existingSecret` and `mountPath`)
- `INTERNAL_CONTEXT_ISSUER` and `INTERNAL_CONTEXT_KID` when `internalContext.enabled`
  (set `internalContext.issuer` and `kid`)

The three telemetry identity variables are always rejected in both
`runtimeConfig.data` and `extraEnv`. Their explicit environment entries take
precedence over `envFrom` resources, including externally managed ones. The
pod fields appear before `OTEL_RESOURCE_ATTRIBUTES` so Kubernetes expands them.
Outside the chart, Stargate preserves an explicit `service.instance.id` in
`OTEL_RESOURCE_ATTRIBUTES`, or generates one ULID for the lifetime of the process.
Use a distinct identity per running instance to keep cumulative metrics separate.

The conditional keys above are also rejected in `extraEnv` while generated by
the chart. Without their corresponding chart option enabled, they can be
supplied manually, for example `IAM_HOSTS` with a different ingress controller.
Do not duplicate managed keys in external ConfigMaps, Secrets, or `extraEnvFrom`;
the chart cannot inspect externally managed resources.

It also rejects known confidential keys in `runtimeConfig.data`, including
database and Redis passwords, Redis URLs, JWT secrets, OTP/password
peppers, SMTP passwords, and the Google/GitHub OAuth client secrets.

Use:

- `runtimeConfig.data` for non-confidential environment variables.
- `runtimeSecret.existingSecret` for confidential runtime values.
- `extraEnv` and `extraEnvFrom` for additional integrations.
- `gatewayConfig` for gateway routes and ACE policies.
- `jwt` for signing keys.
- `traefik`, `trustedProxies`, and `internalContext` for their managed settings.

## Validation

```bash
helm lint ./k8s/stargate
helm lint ./k8s/stargate -f ./k8s/stargate/values-cluster.yaml
helm lint ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml
helm template edge ./k8s/stargate
helm template cluster ./k8s/stargate -f ./k8s/stargate/values-cluster.yaml
helm template traefik ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml
helm lint ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml --set traefik.grpc.enabled=true
helm template traefik ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml --set traefik.grpc.enabled=true
helm lint ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml --set traefik.adminAllowList.enabled=true --set 'traefik.adminAllowList.sourceRange[0]=192.0.2.0/24'
helm template traefik ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml --set traefik.adminAllowList.enabled=true --set 'traefik.adminAllowList.sourceRange[0]=192.0.2.0/24'
python3 ./k8s/stargate/tests/test_admin_allowlist.py
helm lint ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml -f ./k8s/stargate/values-production.yaml
python3 ./k8s/stargate/tests/test_production_values.py
python3 -I ./k8s/stargate/tests/test_telemetry_identity.py
python3 -I ./k8s/stargate/tests/test_rate_limit.py
python3 -I ./k8s/stargate/tests/test_internal_iam_hosts.py
python3 -I ./k8s/stargate/tests/test_connection_pod.py
# Expected failure: an enabled allow-list needs at least one source range.
helm template traefik ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml --set traefik.adminAllowList.enabled=true
helm lint ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml --set internalContext.enabled=true --set internalContext.existingSecret=stargate-internal-context --set internalContext.issuer=https://identity.example.com --set internalContext.kid=gateway-2026-10
helm template traefik ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml --set internalContext.enabled=true --set internalContext.existingSecret=stargate-internal-context --set internalContext.issuer=https://identity.example.com --set internalContext.kid=gateway-2026-10
helm lint ./k8s/stargate -f ./k8s/stargate/values-cluster.yaml --set gatewayConfig.importOnUpgrade=true
helm template cluster ./k8s/stargate -f ./k8s/stargate/values-cluster.yaml --set gatewayConfig.importOnUpgrade=true
helm lint ./k8s/stargate -f ./k8s/stargate/values-cluster.yaml --set migrations.job.enabled=true
helm template cluster ./k8s/stargate -f ./k8s/stargate/values-cluster.yaml --set migrations.job.enabled=true
python3 ./k8s/stargate/tests/test_migrations_job.py  # Requires Python and Ruby.
# Expected failure: migration Jobs require the cluster profile.
helm template edge ./k8s/stargate --set migrations.job.enabled=true
# Expected failure with a kubectl exec alternative:
helm template edge ./k8s/stargate --set gatewayConfig.importOnUpgrade=true
# Expected failure: choose one ingress integration.
helm template traefik ./k8s/stargate -f ./k8s/stargate/values-traefik.yaml --set ingress.enabled=true
# Direct-Service probe for policies allowing the test pod:
helm test stargate --namespace identity
```

The Helm connection-test Pod uses BusyBox 1.36.1 pinned to a multi-platform
index digest (recorded in [VERSIONS.md](VERSIONS.md) and [versions.json](versions.json)),
UID/GID 65534, a read-only root filesystem, dropped capabilities, and no service
account token. Its resource requests are 10m CPU / 16Mi memory and limits are
100m CPU / 32Mi memory. The Pod contacts the Stargate Service directly;
it is outside the Traefik-only ingress peers in `values-traefik.yaml`. For that
example, check health through the public Traefik routes after deployment:

```bash
curl --fail https://identity.example.com/livez
curl --fail https://identity.example.com/readyz
curl --fail https://api.example.com/readyz
```

### Independent IP rate limit

`traefik.rateLimit.enabled` adds the same `rateLimit` Middleware configuration to every identity,
API, admin and gRPC route, before the admin allow-list. It uses Traefik's in-memory
bucket and stays effective while Stargate traffic limits fail open on store errors.
Defaults are disabled, `average: 20`, `period: 1s`, `burst: 200`; set them above
Stargate's ingress allowance (the example permits a burst of 100 and 10/s).

Buckets are per source IP, router and Traefik instance. Referencing the same
Middleware from multiple routes does not share its in-memory state. For N
instances and R routers the aggregate can multiply accordingly; it is not an
aggregate cluster IP limit.

The chart creates R routers as follows:

- Identity: 1.
- Ordinary API: 1 when `apiHosts` is nonempty, combining all API hosts.
- Admin: 1 when `adminAllowList.enabled` is true.
- gRPC: 1 per API host when `grpc.enabled` is true.

The admin allow-list still rejects outside IPs with `403`: its router contributes
only to the theoretical maximum for those IPs and never grants admin access.
For N Traefik instances, one IP can reach **average × N × R** in total, but only
**average × N** for a group of endpoints on one router (for example login and
token endpoints on the identity router). Rates are per configured `period`;
aggregate burst bounds similarly multiply `burst` by N and R.

Keep both `average / period` and `burst` above Stargate's ingress rate and burst.
When increasing Stargate's ingress allowance, increase these backstop values as
well. These are per-IP safeguards: an attack from many IPs can exceed any such
limit and requires network-level or CDN protection.

A new WebSocket handshake consumes allowance; frames on an established
connection do not.

`ipStrategyDepth: null` inherits `adminAllowList.ipStrategyDepth`. Explicit zero
uses the immediate peer; positive depth selects from X-Forwarded-For from the
right. Set Traefik's trusted forwarded-header sources correctly before relying
on that header. NAT shares a bucket across users. See the upstream
[rate-limit reference](https://doc.traefik.io/traefik/reference/routing-configuration/http/middlewares/ratelimit/)
and the [sizing guide](../../docs/sizing.md) before tuning the production overlay.
