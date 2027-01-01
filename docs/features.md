# Features

Some capabilities are switched on or off per deployment with environment
variables. Stargate reads them once at startup, so a change needs a restart.
An invalid value, or a combination that cannot work, stops startup with a
message that names the variable. The active features are logged at startup:

```text
Features: signup=invite passwordless=off console=on social=[github]
```

| Variable | Default | Controls |
| --- | --- | --- |
| `SIGNUP_MODE` | `invite` | Who may create accounts: `open`, `invite`, or `closed` |
| `SIGNUP_ALLOWED_DOMAINS` | none | Email domains self-registration is limited to (`open` only) |
| `PASSWORDLESS_LOGIN_ENABLED` | `false` | Signing in with an emailed code instead of a password |
| `CONSOLE_ENABLED` | `true` | Serving the Console app |
| `GOOGLE_OAUTH_CLIENT_ID` + `GOOGLE_OAUTH_CLIENT_SECRET` | unset | Google sign-in, on when both are set |
| `GITHUB_OAUTH_CLIENT_ID` + `GITHUB_OAUTH_CLIENT_SECRET` | unset | GitHub sign-in, on when both are set |

Booleans accept `true`/`false`, `1`/`0`, `yes`/`no`, and `on`/`off`, in any
case; anything else is an error rather than `false`.

## How a disabled feature answers

A disabled feature keeps its routes, which answer before reading the request:

```json
{
  "code": "feature.disabled",
  "message": "This feature is disabled on this server",
  "params": { "feature": "signup" }
}
```

with status `404`. `params.feature` is `signup`, `invitations`,
`passwordless_login`, `console`, `social` (`/oauth/state` with no provider),
`social_google`, or `social_github`. The routes stay mounted on purpose:
paths Stargate does not serve fall through to the gateway, which could proxy
them to an upstream.

To discover what is on:

- `GET /account/features` (public, cacheable for a minute), used by the
  hosted login app:

  ```json
  { "signupMode": "invite", "passwordlessLogin": false, "socialProviders": ["github"] }
  ```

- `GET /admin/health` (administrators) adds `signupAllowedDomains` and
  `console`; the Console dashboard shows them in its "Sign-in options" panel.

## Account creation

`SIGNUP_MODE` decides who may create accounts. Administrators always can,
with `POST /admin/users` (or the Console).

| | `open` | `invite` (default) | `closed` |
| --- | --- | --- | --- |
| Self-registration, `POST /signup` | yes | `404` (`signup`) | `404` (`signup`) |
| First social sign-in, email without an account | creates the account | `403 social.account_not_provisioned` | `403 social.account_not_provisioned` |
| Social sign-in to an existing account | yes | yes | yes |
| Admin invitations: create, list, resend, revoke (`/admin/users/invitations`, `/admin/users/organizations/{org_id}/invitations/{id}`) | yes | yes | `404` (`invitations`) |
| Completing a signup from the emailed link, `GET`/`PUT /signup` | yes | invitations only | `404` (`invitations`) |

- **`SIGNUP_ALLOWED_DOMAINS`** limits self-registration and accounts created
  by a first social sign-in to these domains: comma-separated, matched
  exactly against the email's domain (`example.com` does not cover
  `sub.example.com`; no wildcards). Others get
  `403 signup.domain_not_allowed`. Admin invitations and creations are not
  limited. Setting it with a mode other than `open` stops startup.
- **A stricter mode applies to self-service signups under way.** A pending
  self-registration completes only while the mode is still `open` and its domain
  still allowed.
- **Admin invitations are durable.** They live in SQL for seven days, are listed
  with a derived `pending` / `expired` status, can be resent with a new link (the
  previous one stops working) and can be revoked. The emailed link carries an
  opaque token; only its hash is stored. With `SIGNUP_MODE=closed` the invitation
  routes answer `404`, so an outstanding invitation cannot be completed.
- `POST /signup` still answers the same way whether or not the address has an
  account; the domain check depends on the address only.
- The hosted login page links to sign-up only in `open` mode, and `/auth/signup`
  without a link explains that accounts come from an administrator.

## Passwordless login

`PASSWORDLESS_LOGIN_ENABLED=true` turns on `POST`/`PUT
/account/login/otp/email`: the user enters an email address and signs in with
the code sent to it. The hosted login page then shows "Sign in with email
code".

- It needs `EMAIL_OTP_PEPPER`, which secures the codes; without it startup
  stops.
- The start answers the same for every address: an existing account's
  challenge is stored and emailed after the response, so neither the answer nor
  a store failure on that key reveals the account.
- With `MFA_MODE=required` startup stops: a code alone would never be enough.
- Users who need MFA (`MFA_MODE=optional` with MFA enabled, or super-admins
  when `MFA_REQUIRED_FOR_SUPER_ADMIN=true`) still cannot use it.

## Social sign-in

A provider is on when both its client id and secret are set; one without the
other stops startup. Without credentials its routes answer `404` instead of
an upstream error.

The hosted login page then shows "Continue with Google" / "Continue with
GitHub". The button goes to `/oauth/{provider}/start?return_to=...`, which
redirects to the provider. When the provider returns, Stargate applies the
same MFA policy and code request limits as for password sign-in. If the
account needs MFA, the browser goes to `/auth/login/mfa` to enter the emailed
code. Stargate starts the session and sets its cookie only after the code
is verified. Sign-in then continues through the organization picker to
`return_to`, resuming any parked OpenID Connect request. If the challenge
cannot start, the callback redirects to the login page with
`error=too_many_attempts` for a rate limit or `error=server_error` for a
server failure.

The code page tells users to check their account's email, without displaying the
address, for password, Google and GitHub sign-in alike. Expired challenges,
including stored challenges whose format the running version cannot read, are
removed and answer `401 otp.code_invalid_or_expired`. The page offers a return
to login while keeping `return_to`, so a new sign-in resumes the original app.
Store outages still answer `503 auth.state_unavailable` and can be retried after
recovery.

The second factor is an email code. For a Google account with a Gmail
address, whoever controls the Google account also has access to that inbox.

Register these callbacks with the providers:

- GitHub OAuth app, "Authorization callback URL": `<public URL>/oauth/github`.
- Google OAuth client, "Authorized redirect URI": `<public URL>/oauth/google`,
  and the same value in `GOOGLE_OAUTH_REDIRECT_URI`.

Details:

- Stargate asks GitHub for `user:email` and Google for
  `openid email profile`: accounts are matched by an email the provider
  verified, otherwise `403 social.email_unverified`. An address that is not
  deliverable (syntax or the 254-octet column) answers `403 social.email_invalid`
  before any account is read or created.
- Whether a first sign-in creates the account follows `SIGNUP_MODE` (see
  above).
- The sign-in is bound to the browser that started it by a short-lived
  `social_state` cookie, so a callback URL from someone else's sign-in
  cannot sign another browser in. `return_to` must be a path on this server
  or a URL on an origin the deployment trusts with browsers: `JWT_ISSUER`,
  `OAUTH_BASE_URL`, `AUTH_PUBLIC_BASE_URL`, `TRUSTED_ORIGINS`, `CORS_ORIGINS`,
  or the origin the browser reached Stargate at. Both origin lists are read
  and validated at startup: an invalid entry stops the server. Others get
  `400` and a warning in the log that names the value.
- API clients can run the provider authorization themselves using a `state`
  from `POST /oauth/state`. The callback returns JSON tokens (`200`) or the
  same `202` challenge as `POST /account/login` when MFA is required. Send
  `{"code":"..."}` to `PUT /account/login/mfa/challenges/{challenge_id}`
  using the returned `challengeId` to complete sign-in and receive tokens.

## Console

`CONSOLE_ENABLED=false` stops serving the Console app: its path
(`CONSOLE_APP_BASE_PATH`, default `/stargate`) answers `404`. The admin API
(`/admin/*`) and the Console's OAuth client stay, so a Console hosted
elsewhere (`CONSOLE_PUBLIC_URL`) keeps working.

The Console may be served from a different origin than the OAuth provider.
Authorize, token, revocation, logout, the API message catalog, and the profile
language preference stay on the issuer, where the session cookie lives; `/admin`
is called on the Console's origin. `CONSOLE_PUBLIC_URL`
is the Console's public origin: it derives the callback and
`post_logout_redirect_uri` registered by `admin bootstrap`, and the identity
plane admits it on `/oauth/token`, `/oauth/revoke`, `GET /i18n/{locale}`, and
`GET`/`PUT /account/profile` only. The Console image embeds no deployment URLs:
at startup the browser reads the issuer, the hosted auth app URL, the OAuth
client ID, and the callback from the server's
`<CONSOLE_APP_BASE_PATH>/config.json`, so one released image serves both a
single-origin and a split-origin deployment. With one origin, leave
`CONSOLE_PUBLIC_URL` unset: the runtime configuration defaults to the same
deployment as before. While the Console is enabled, an invalid
`CONSOLE_OAUTH_CLIENT_ID` or a callback that is neither HTTPS nor loopback HTTP
(also when it is derived) stops startup; use an HTTPS `CONSOLE_PUBLIC_URL` or
set `CONSOLE_ENABLED=false`.

## What is not switchable

OpenID Connect provider capabilities (`response_mode=form_post`,
`private_key_jwt`, consent, back-channel logout, `acr_values`) have no global
switches: each is opted into per client, and a server without such clients
does not use them. The Console signs in through the provider, so the provider
itself cannot be turned off.

## Examples

Workforce or internal use: administrators create accounts, nothing public.

```env
SIGNUP_MODE=closed
MFA_MODE=required
# On public nodes; serve the Console from an internal one.
CONSOLE_ENABLED=false
```

B2B: invitations, or open registration for the company's domains.

```env
SIGNUP_MODE=open
SIGNUP_ALLOWED_DOMAINS=example.com,example.org
```

Consumer apps: anyone can register, with social and passwordless sign-in.

```env
SIGNUP_MODE=open
PASSWORDLESS_LOGIN_ENABLED=true
# openssl rand -hex 32
EMAIL_OTP_PEPPER=...
GITHUB_OAUTH_CLIENT_ID=...
GITHUB_OAUTH_CLIENT_SECRET=...
```

Edge gateway for machine clients (API keys, `client_credentials`): no
end-user sign-up.

```env
SIGNUP_MODE=closed
```

## Kubernetes

With the [Helm chart](../k8s/stargate/README.md#features), put the switches in
`runtimeConfig.data` and the secrets (`EMAIL_OTP_PEPPER`, the OAuth client
secrets) in `runtimeSecret`.
