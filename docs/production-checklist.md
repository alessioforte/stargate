# Production checklist (Kubernetes)

Use this list before exposing a Stargate cluster deployment to real users. It
assumes Traefik in front of three cluster replicas, CloudNativePG, and Redis,
installed with `k8s/stargate/values-traefik.yaml` plus
`k8s/stargate/values-production.yaml`:

```bash
helm upgrade --install stargate oci://ghcr.io/<owner>/charts/stargate \
  --version <version> -f values-traefik.yaml -f values-production.yaml
```

`values-production.yaml` is an overlay: maps merge with the Traefik example,
lists such as `networkPolicy` rules and `extraVolumes` replace it. Replace every
example hostname, CIDR, Secret name and image tag.

## Before installing

- [ ] **Image**: a released tag (or digest) built by `release.yml`, not a local build.
- [ ] **Hostnames and TLS**: DNS for the identity, API, and Console hosts; a
      certificate covering all of them, in `traefik.tls.secretName` or through
      `traefik.tls.certResolver`.
- [ ] **Issuer**: `JWT_ISSUER` and `OAUTH_BASE_URL` use the public `https://`
      identity URL. It decides `Secure` cookies and HSTS behind Traefik.
- [ ] **Console origin**: with the Console served by the admin listener, set
      `traefik.adminHost`; the chart sets `CONSOLE_PUBLIC_URL` to its public
      `https://` origin and passes `bootstrap.oauthClientId` /
      `bootstrap.oauthRedirectUri` to the server as `CONSOLE_OAUTH_CLIENT_ID` /
      `CONSOLE_OAUTH_REDIRECT_URI`. The identity plane admits that origin on
      `/oauth/token`, `/oauth/revoke`, `GET /i18n/{locale}`, and
      `GET`/`PUT /account/profile` only, and `admin bootstrap` registers the Console
      callback and `post_logout_redirect_uri` from the same values. The released
      image embeds no deployment URLs: the server publishes them at
      `<CONSOLE_APP_BASE_PATH>/config.json` and the Console reads them before its
      first call, so the same tag serves a single-origin and a split-origin
      deployment. With one origin, `CONSOLE_PUBLIC_URL` may stay on the identity
      URL.
- [ ] **Trusted proxies**: each `listeners[].trustedProxies` lists only the
      ingress pod network of that listener; internal listeners list none.
- [ ] Recalculate SQL connections for replicas, rollout surge and overlapping Job
      pools; the notification listener is already inside each server pool. See
      [Cluster sizing](sizing.md) for examples, load results and NAT/backstop scope.
- [ ] Set `PASSWORD_HASH_CONCURRENCY` for the pod's CPU/memory budget. Its product
      with `ARGON2_MEMORY_KIB` must fit with room for the process, buffers and stores;
      foreground work waits at most 5s before `503 iam.overloaded`.
- [ ] **Runtime Secret** (`runtimeSecret.existingSecret`) with `POSTGRES_PASSWORD`,
      `REDIS_URL` (`rediss://...`), `REDIS_PASSWORD`, `PASSWORD_PEPPER`,
      `EMAIL_OTP_PEPPER`, `SMTP_USERNAME`, `SMTP_PASSWORD`, and the client secrets of any
      enabled social provider. Store the peppers in your secret manager as well:
      changing `PASSWORD_PEPPER` invalidates every stored password hash.
- [ ] **Migration Secret** (`migrations.job.existingSecret`) with a schema-owner role
      (`POSTGRES_USERNAME`, `POSTGRES_PASSWORD`); the runtime role has DML only.
      The migration role also needs `CREATE` on the database to install the trusted
      `pg_trgm` extension in `public`, unless it is already installed in `public`.
      Enable the extension in the managed service when required. See
      [admin search prerequisites](admin-search.md).
- [ ] **Redis memory policy**: set `maxmemory` and `maxmemory-policy noeviction`.
      An eviction policy, `volatile-lru` included, can delete sessions and
      revocations, because Stargate sets an expiry on them; an evicted revocation
      makes its token valid again until the token expires. Redis starts without a
      bound (`maxmemory 0`), and many managed services default to `volatile-lru`.
      A full Redis with `noeviction` answers new sign-ins with `503` while existing
      sessions stay readable. See [Redis state keys](redis-keys.md#memory-policy).
- [ ] **CA bundles**: the CNPG CA Secret (`<cluster>-ca`, key `ca.crt`) and the Redis CA,
      mounted by `extraVolumes`. `POSTGRES_SSLMODE=verify-full` and `REDIS_CA_FILE`
      refuse unverified connections.
- [ ] **JWT keys**: one Secret per key from `stargate jwt generate-key`, listed in
      `jwt.keys`, with `jwt.activeKid` set. Keep an offline copy.
- [ ] **Internal context** (if backends verify `stargate-context`): signing key Secret from
      `stargate internal-context generate-key`; backends fetch the JWKS through the public
      identity host, never the Stargate Service.
- [ ] **Plane separation**: the chart declares named listeners with
      `identity,gateway` on the public listener and `admin` on restricted
      listener(s). On IAM hosts, public `/admin` and the configured Console path
      must return Stargate `404`; `/docs` on that listener must not list admin
      operations. Check the per-listener NetworkPolicy: a listener without
      `clients` gets no rule for its port, so it accepts nothing, and a listener
      with `trustedProxies` must name the ingress pods in `clients`.
- [ ] **Origin isolation**: set `IAM_HOSTS` to dedicated identity/admin hostnames and
      constrain gateway routers to API hosts. Resolve the startup warning about
      unrestricted IAM hosts and hostless gateway routers. An upstream sharing the
      IAM origin can make same-origin requests despite browser origin checks.
- [ ] **Browser origins**: the origin guard trusts the public URL's origin and
      `AUTH_PUBLIC_BASE_URL`'s origin, plus explicit `TRUSTED_ORIGINS`; configure CORS
      separately. On routes whose credential is the session token, requests carrying
      `Authorization` skip the guard; login, OTP/MFA login, refresh token, sign-up,
      reset, consent, and logout confirmation stay guarded even with that header.
      Missing `Origin` with `Sec-Fetch-Site: same-site` or `cross-site` is denied on
      sensitive IAM routes;
      non-browser calls without those headers remain supported. Test any reverse proxy
      preserves both headers.
- [ ] **Hosted app pages**: `/auth` and the Console answer with a strict
      Content-Security-Policy (scripts only from their own build, API origins in
      `connect-src`), `Referrer-Policy: strict-origin`, `Permissions-Policy` and
      `Cross-Origin-Opener-Policy: same-origin`. The auth app leaves `form-action`
      unrestricted so its native forms can follow redirects to relying-party
      origins; the Console restricts it to its own origins. HTML is `no-cache`
      while hashed `assets/` are immutable and precompressed variants add
      `Vary: Accept-Encoding`. Keep these headers if a reverse proxy rewrites
      responses. Over HTTPS the session cookie is `__Host-jwt` (browser-enforced
      `Secure`, `Path=/`, no `Domain`); plain HTTP uses `jwt`, and upstreams never
      receive either.
- [ ] **Admin credentials**: use bearer tokens or `x-api-key` headers. Cookies and
      query credentials cannot authenticate `/admin`; IAM access tokens in query
      parameters are ignored. `GET /signup` verification uses a bearer purpose
      token too. OAuth/OIDC `code`, `state`, `id_token_hint` and UserInfo POST form
      `access_token` keep their protocol-defined roles.
- [ ] **Admin access**: `traefik.adminAllowList.sourceRange` contains only operator
      networks (VPN or office egress).
- [ ] **Email**: an authenticated SMTP relay with SPF and DKIM for the sender domain;
      `SMTP_TLS=starttls` (or `implicit`) so credentials never leave in plaintext.
- [ ] **Network policy**: egress rules match your PostgreSQL, Redis, SMTP, collector,
      backends and any external OAuth/JWKS endpoints.

## Settings the overlay enforces

| Setting | Value | Why |
| --- | --- | --- |
| `POSTGRES_SSLMODE` | `verify-full` | The default `prefer` does not verify the server. |
| `POSTGRES_CREATE_DATABASE` | `false` | CNPG creates the database; no maintenance-DB access. |
| `REDIS_CA_FILE` + `rediss://` | private CA | Redis carries sessions and tokens. |
| `MFA_REQUIRED_FOR_SUPER_ADMIN` | `true` | Super-admins sign in with a second factor. |
| `MFA_ADMIN_STEP_UP_REQUIRED` | `true` | Admin operations need a recent step-up. |
| `SIGNUP_MODE` | `invite` | No self-registration unless you choose `open`. |
| `SMTP_TLS` | `starttls` | STARTTLS required before any SMTP data; `none` with credentials is refused. |
| `migrations.job.enabled` | `true` | Schema changes run once, before the rollout. |
| `topologySpreadConstraints` | one replica per node | A node failure leaves two replicas. |
| `podDisruptionBudget.maxUnavailable` | `1` | Drains and upgrades keep two replicas serving. |
| `traefik.adminAllowList.enabled` | `true` | Admin API and Console only from operator networks. |
| `LOG_FORMAT` | `json` | One JSON object per line for the log pipeline. |

Traffic limits fail open when Redis is unavailable (`on_store_error: allow`, the
default). Keep a rate limit on Traefik as a safety net during a Redis outage, or set
`on_store_error: deny` where an unlimited window is not acceptable.

## After installing

- [ ] `/readyz` is `200` on every replica; `/admin/health` (admin key) shows healthy SQL
      and Redis, `limits.storeDegraded: false`, and the same `config.gatewayRevision` on
      every replica.
- [ ] Discovery and JWKS answer on the identity host with the public issuer.
- [ ] The first super-admin is bootstrapped, enrols MFA, and signs in to the Console.
- [ ] From outside the allow-list, `/admin/me` and `/stargate` return Traefik `403`.
- [ ] A password reset email arrives with a link on the public identity host.
- [ ] Traces and metrics reach the collector; logs are JSON with `request_id`.
      Confirm a distinct `service.instance.id` on each replica's telemetry. The
      chart sets it from the pod name together with pod/namespace attributes.
      Outside Kubernetes, keep the generated per-process ULID or configure a
      distinct ID per instance in `OTEL_RESOURCE_ATTRIBUTES`.
- [ ] The audit outbox drains: `GET /admin/outbox-events` shows published events, and the
      consumer of `AUDIT_REDIS_STREAM` is running. Create `audit-archiver` with
      `XGROUP CREATE audit.raw audit-archiver 0 MKSTREAM`, set
      `AUDIT_STREAM_CONSUMER_GROUPS=audit-archiver` consistently on all replicas,
      and confirm the archive is durable before `XACK`. Require Redis 7.4+ or
      Valkey 9.0+ and monitor pending age and relay pauses.
- [ ] For archive acknowledgements, deploy an archive that writes them, upgrade
      all Stargate replicas, then set `AUDIT_ACK_STREAM` on every replica.
      The archive must recreate its raw consumer group from `0-0`. Verify
      the Redis ACLs and size PostgreSQL for retained rows and archive outages.
      Review `AUDIT_OUTBOX_RETENTION` (default `30d`), measured from archival
      when acknowledgements are enabled and from publication otherwise.
      Confirm that `GET /admin/outbox-events?status=archived` lists new events
      and that `status=dead_lettered` stays empty.
      See [Audit delivery](audit-events.md#archive-acknowledgements).

- [ ] Configure the collector's OTLP destination and implement the recommended
      views and [alert catalog](monitoring.md) in the infrastructure repository.
      Preserve resource identity, verify notification delivery and monitor
      collector health separately. No backend-specific monitoring resources
      are installed by the Stargate chart.

## Operations

- [ ] PostgreSQL backups to object storage, with a restore tested end to end.
- [ ] A decision on Redis persistence and failover. Losing Redis signs every user out and
      invalidates refresh tokens. See [Redis topologies](redis-topologies.md) for
      standalone and Redis Cluster failover.
- [ ] Alerts on 5xx rate, `stargate.limits.store_errors`, failed configuration
      activations, audit relay errors and backlog, open circuit breakers, SQL pool
      saturation and certificate expiry.
- [ ] External backups of gateway configuration and ACE rules with
      `stargate config export`. Use `stargate config versions` to find a prior
      version and `config export --version N` to retrieve it. Version history
      stays in the database; exports provide backups outside that database.
- [ ] Documented key rotation for JWT and internal-context keys, rehearsed once.
