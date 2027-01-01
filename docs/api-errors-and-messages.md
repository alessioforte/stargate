# API Errors and Messages

Stargate exposes stable, domain-specific codes for errors and successful
message responses. Clients use the code for behavior and localization; the
English `message` remains a safe fallback.

## Error envelope

`403 user.super_admin_mutation_forbidden` means the target account is a
super-admin and the caller lacks a super-admin principal. Admin-key capabilities
cannot override this protection; see [admin-key permissions](admin-keys.md).

```json
{
  "message": "User not found",
  "code": "user.not_found",
  "type": "not_found",
  "link": "https://docs.example.com/errors/user.not_found",
  "params": {
    "id": "01J..."
  }
}
```

- `code`: stable lookup key and public API contract.
- `type`: broad category for filtering and presentation.
- `message`: safe English fallback. Internal causes are never returned here.
- `link`: documentation URL for the exact code.
- `params`: optional, safe values used to interpolate localized templates.

Successful message responses use the smaller shape:

```json
{
  "message": "User deleted successfully",
  "code": "user.deleted",
  "params": {
    "id": "01J..."
  }
}
```

OAuth/OIDC endpoints keep their RFC-defined error envelope when the protocol
requires it.

## Catalog endpoints

`GET /i18n/{locale}` returns a complete catalog:

```json
{
  "schema": "stargate/i18n/v1",
  "locale": "it",
  "fallbackLocale": "en",
  "version": "<content sha256>",
  "messages": {
    "errors": {},
    "messages": {}
  }
}
```

English strings are generated from the Rust definitions. Other locales contain
only authored overrides internally and fall back to English when the public
catalog is built. The response supports `ETag`/`If-None-Match` and includes
`Content-Language`.

`GET /docs/errors` returns the complete error metadata used to build a
documentation UI: code, HTTP status, type, English fallback, and link.

## Adding or changing a code

1. Add the semantic variant and metadata to `src/err/types.rs`, or add a
   successful message to `src/web/messages.rs`.
2. Use the typed variant at the call site. Do not construct string codes.
3. Add its Italian text to `src/api/i18n/it.json`.
4. Add safe interpolation values with `with_param`; never include secrets or
   internal error causes.
5. Run the catalog tests. They verify uniqueness, complete published catalogs,
   an Italian text for every code, valid override keys, and stable content
   versions.

Codes may be added, but an existing code must not be renamed or reused for a
different condition once clients depend on it.

## Gateway lifecycle errors

| Code | HTTP status | Condition |
| --- | --- | --- |
| `gateway.overloaded` | 503 | Primary admission or internal-context signing capacity is exhausted |
| `gateway.ingress_rate_limit_exceeded` | 429 | The client network exhausted its gateway ingress allowance, before authentication or routing |
| `gateway.ingress_unavailable` | 503 | The ingress limiter store fails or exceeds its deadline with `on_store_error: deny` |
| `gateway.path_invalid` | 400 | The request path or a rewrite fails the [gateway path rules](config-v1.md#routing) |
| `gateway.limiter_unavailable` | 503 | A rate/quota policy store fails or exceeds its deadline with `on_store_error: deny` |
| `gateway.organization_limits_unavailable` | 503 | SQL lookup of organization limit overrides fails; always fail-closed, independently of `on_store_error` |
| `gateway.limit_configuration_invalid` | 500 | An applied limit is unknown, incompatible or otherwise invalid; never fail-open |
| `gateway.replay_memory_exhausted` | 503 | Required failover replay cannot reserve storage |
| `gateway.upload_timeout` | 408 | Upload/replay buffering makes no data progress |
| `gateway.request_body_failed` | 400 | The client request body fails during streaming or replay buffering |
| `gateway.timeout` | 504 | Connection, headers, or absolute finite budget expires |
| `gateway.cancelled` | 503 | Gateway work is cancelled during shutdown |
| `gateway.grpc_http2_required` | 502 | Upstream does not allow HTTP/2, which gRPC requires |

Signing overload responses contain `phase=signing` and reason
`signing_queue_full` or `signing_queue_timeout`; they contact no upstream and do
not trigger failover. Timeout/cancellation responses may contain a safe `phase`
parameter. Once headers have been sent, a body/session timeout closes the stream instead of sending a
second JSON response or retrying. Mirror capacity/memory saturation skips optional
mirror traffic. See [runtime budgets](config-v1.md#runtime-deadlines-and-resource-budgets).

Ingress throttling includes integer-second `Retry-After`, `X-RateLimit-Limit`,
`X-RateLimit-Remaining`, and `X-RateLimit-Scope: ingress`. An allowed admission
leaves response limit headers to the selected resource policies. Probes bypass
both gateway and IAM limits.

All ingress, resource rate/quota, and IAM/admin `429` responses use decimal
seconds in `Retry-After`, rounding fractional seconds upward; a missing limiter
duration defaults to `60` seconds. Rate/quota metadata is retained. All `503`
errors, including gateway overload, retain their `10`-second delay. See
[rate and quota policies](config-v1.md#policies) for the header contract.

Request-body failures and `gateway.request_preparation_failed` (500), including
invalid upstream URIs and internal-context failures, stop dispatch without
failover or upstream-health penalties. Eligible operations may fail over on
`upstream.connection_failed` (502), `gateway.grpc_http2_required` (502), or
configured upstream response statuses;
ordinary mutations return the first result. See [replay eligibility](config-v1.md#automatic-replay-and-mutations).

## IAM limit errors

IAM endpoints charge the same `ingress.limit` as the gateway, to a bucket of
their plane for the client network; authenticated `/admin/*` principals also
have a bucket of their own. See
[IAM and admin limits](config-v1.md#iam-and-admin-limits).

| Code | HTTP status | Condition |
| --- | --- | --- |
| `iam.ingress_rate_limit_exceeded` | 429 | The client network exhausted its ingress allowance on the endpoint's plane (identity or admin), before authentication (`X-RateLimit-Scope: ingress`) |
| `iam.rate_limit_exceeded` | 429 | An authenticated admin user or admin key exhausted its own `/admin/*` budget (`X-RateLimit-Scope: subject`) |
| `iam.overloaded` | 503 | Foreground password hashing, verification or history admission exceeded 5s; not a failed login attempt. `Retry-After: 10` |
| `iam.limiter_unavailable` | 503 | The IAM limiter store fails, or the ingress check exceeds `ingress.timeout`; `params.scope` is `ingress` or `subject` |

## Store unavailability

Session, revocation, cached API key, OAuth provider state and account-flow
state (OTP/MFA challenges and step-up markers, password-reset requests, pending
signups) are read or written from the shared state store. When it fails or
exceeds its deadline, those checks fail closed with `503`
`auth.state_unavailable` and `Retry-After: 10`; the request neither issues a
session nor completes a check that did not pass. OAuth endpoints keep their
RFC 6749 error envelope. The total store wait for one request is
`REDIS_SECURITY_TIMEOUT_MS` (default `1000`), including the ingress check.
Restoring the store restores the flows without a restart. The pending state of
the public email flows (a password-reset request, a pending signup, a
passwordless challenge) is written after their response, so a failure there
never turns an answer into a `503`; the throttles that come first still do.

| Code | HTTP status | Condition |
| --- | --- | --- |
| `auth.state_unavailable` | 503 | The security state store is unavailable or over budget; `Retry-After: 10` |

## Per-recipient email limits

Unauthenticated requests that send email to an address from the request body
(`POST /account/credentials`, `POST /signup`, `POST /account/login/otp/email`)
are also limited per recipient, independently of the client IP, so one address
cannot be flooded from many sources. The address is compared case-insensitively
and the check runs before any account lookup: unknown addresses are counted and
denied the same way.

| Code | HTTP status | Condition |
| --- | --- | --- |
| `email.recipient_rate_limited` | 429 | The address reached its hourly limit for this flow: 5 password-reset or signup requests, 10 passwordless codes. `Retry-After: 3600` |

Each flow has its own budget, so flooding one does not block the others.
Denied requests are not counted, so a continuing flood does not extend the window.

`POST /account/credentials` answers `200 password.reset_requested` whether or
not an account uses the address. Everything that depends on the account (the
pending request and its email) happens after the response, so neither the
answer nor a store failure on those keys can reveal an account: an address with
an account and one without get the same response even while those keys fail.
Each new request issues a new link and ends the previous one.

`POST /signup` (only with `SIGNUP_MODE=open`) likewise answers
`200 signup.requested` for any valid address:
a new address receives a verification link, a pending signup receives a new
link that ends the previous one, and an address that already has an account
receives a sign-in reminder instead. The pending signup and the reminder are prepared after the response,
so a store failure on the signup keys answers the same for every address.
`signup.user_already_exists` and `signup.request_already_exists` remain
for admin invitations and for completing a signup with a verified token.

Admin invitations live in SQL, so listing, resending and revoking them does not
depend on the state store. Opening an invitation link is the same `GET /signup`
call as a self-registration link: a link that is unknown, revoked, already used
or replaced by a resend answers `404 signup.request_not_found`, because the
opaque token does not reveal which flow it belongs to. One past its seven-day
deadline answers `400 signup.invitation_expired`. Completing a signup with the
completion JWT of a page already opened from a link that was later replaced,
revoked or completed answers `404 signup.invitation_not_found`.

The same holds for the passwordless start (`POST /account/login/otp/email`):
the account's challenge is stored and sent after the response, so a store
failure on its key answers the same as for an address without an account.

In the three flows a store outage that reaches the throttles above still
answers `503 auth.state_unavailable` for every address, and a failed background
write is logged without the address: the caller keeps the generic `200` and
can ask again.

## Disabled features and account creation

Operators can switch some capabilities off (`SIGNUP_MODE`,
`PASSWORDLESS_LOGIN_ENABLED`, `CONSOLE_ENABLED`, social providers without
credentials). Their routes stay mounted and answer
`404 feature.disabled`, with `params.feature` naming the capability, before
the request body or query is read. `GET /account/features` tells clients what
is on.

| Code | HTTP status | Condition |
| --- | --- | --- |
| `feature.disabled` | 404 | `params.feature`: `signup` (`POST /signup`, or completing a self-registration, outside `SIGNUP_MODE=open`), `invitations` (the admin invitation routes and `GET`/`PUT /signup` with `SIGNUP_MODE=closed`), `passwordless_login` (`/account/login/otp/email`), `console`, `social` (`/oauth/state` with no provider), `social_google`, `social_github` |
| `signup.request_not_found` | 404 | The signup or invitation link is expired, unknown, already used or replaced on `GET /signup`; a self-service `PUT /signup` names a request that is gone |
| `signup.invitation_not_found` | 404 | An administrator resends or revokes an invitation that does not exist or, on the routes of one organization, does not belong to it; `PUT /signup` with the completion JWT of a signup page opened from an invitation that was later replaced, revoked or completed |
| `signup.invitation_expired` | 400 | The invitation is past its seven-day deadline |
| `password.reset_request_invalid` | 401 | The reset token is expired, unknown, already used or replaced, or the `Authorization` Bearer is absent, on `GET` and `PUT /account/credentials` |
| `signup.domain_not_allowed` | 403 | The email's domain is not in `SIGNUP_ALLOWED_DOMAINS`, on `POST /signup`, its completion, or a first social sign-in; `params.domain` |
| `social.account_not_provisioned` | 403 | A social sign-in for an email with no account, outside `SIGNUP_MODE=open`; `params.provider` |
| `social.email_invalid` | 403 | A social sign-in whose provider-verified email is not a deliverable address or exceeds 254 octets; `params.provider` |

The domain check depends on the address only, so `POST /signup` still reveals
nothing about existing accounts.
