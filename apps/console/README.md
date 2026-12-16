# Stargate Console

Vite React management console for Stargate. Authentication is handled through the hosted
Stargate auth app with OAuth Authorization Code + PKCE.

## Local Development

```bash
npm install
npm run dev
```

The dev server listens on `http://localhost:3011`. The Console reads its
configuration from the server at `<CONSOLE_APP_BASE_PATH>/config.json` and
calls `/admin` on its own origin, so the dev server proxies both to
`http://localhost:5050`. Run Stargate with the Console's origin:

```bash
CONSOLE_PUBLIC_URL=http://localhost:3011 cargo run --features edge
```

Set `AUTH_PUBLIC_BASE_URL=http://localhost:3010` on the server to point the
sign-in flow at the auth app's dev server instead of the server-hosted one.

The identity plane admits the Console origin on `/oauth/token`, `/oauth/revoke`,
`GET /i18n/{locale}`, and `GET`/`PUT /account/profile` automatically.

Provision the client together with the first administrator:

```bash
cargo run --features edge -- admin bootstrap \
  --email admin@localhost \
  --generate-password \
  --oauth-redirect-uri http://localhost:3011/stargate/auth/callback
```

The resulting `stargate_console` OAuth client is a public browser client:

```json
{
  "clientId": "stargate_console",
  "tokenEndpointAuthMethod": "none",
  "grantTypes": ["authorization_code", "refresh_token"],
  "responseTypes": ["code"],
  "redirectUris": ["http://localhost:3011/stargate/auth/callback"],
  "scopes": ["openid", "email", "profile", "offline_access"],
  "attrs": {
    "first_party": true,
    "system": true
  }
}
```

No client secret is used because this is a browser app. PKCE protects the
authorization code flow.

## Tokens

The access token lives only in the Console's memory. The refresh token and the
ID token are kept in the tab's `sessionStorage`; reloading the page renews the
access token from the refresh token. A response to token renewal closes the
session and clears the stored tokens only on 400 or 401, as does a missing
refresh token; every other renewal failure, including other 4xx, 429, 5xx and
network errors, keeps them so the next request can retry. An admin API 401 that
remains after a successful renewal also clears the tokens and returns to
sign-in. Admin API calls treat network errors, 429 and every 5xx as transient:
while the shell is open the Console shows a non-blocking warning, otherwise the
error page explains the outage and offers Retry, and both retry the session
check after `Retry-After` (10 seconds when the header is unreadable) with a
bounded number of automatic attempts. While the shell shows the warning, a
successful health poll also rechecks the session once and reloads errored lists
so the open page recovers without a reload. Any other definitive failure of the
session check, such as a 403, shows the error page without automatic retries.
The server serves the app with a strict Content-Security-Policy, so a script
injected into the page cannot read the stored tokens.

When opening the console from another device, serve it over HTTPS. Browsers
expose `crypto.subtle` only in secure contexts, and the PKCE flow needs
SHA-256. `http://localhost` works for local development, but
`http://<raspberry-pi-ip>` is not treated as secure. The Console uses the URLs
the server publishes, so serve it behind HTTPS and set `CONSOLE_PUBLIC_URL` to
the origin users open.

## Checks

```bash
npm run build
npm run lint
```
