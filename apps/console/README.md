# Stargate Console

Vite React management console for Stargate. Authentication is handled through the hosted
Stargate auth app with OAuth Authorization Code + PKCE.

## Local Development

```bash
npm install
npm run dev
```

The dev server listens on `http://localhost:3011`.

Required local env:

```text
VITE_API_URL=http://localhost:5050
VITE_AUTH_URL=http://localhost:3010
VITE_OAUTH_CLIENT_ID=stargate_console
VITE_OAUTH_REDIRECT_URI=http://localhost:3011/auth/callback
```

`VITE_ISSUER_URL` defaults to `VITE_API_URL` (or the page origin when that is
unset). Set it when the Console is served from a different origin than the
identity plane: authorize, token, revocation, logout, the API message catalog,
and the profile preference then stay on the issuer, where the session cookie
lives, while `/admin` calls go to `VITE_API_URL`. With one origin, leave it
unset and nothing changes.

The identity plane admits the Console origin on `/oauth/token`, `/oauth/revoke`,
`GET /i18n/{locale}`, and `GET`/`PUT /account/profile` automatically.

Provision the client together with the first administrator:

```bash
cargo run --features edge -- admin bootstrap \
  --email admin@localhost \
  --generate-password \
  --oauth-redirect-uri http://localhost:3011/auth/callback
```

The resulting `stargate_console` OAuth client is a public browser client:

```json
{
  "clientId": "stargate_console",
  "tokenEndpointAuthMethod": "none",
  "grantTypes": ["authorization_code", "refresh_token"],
  "responseTypes": ["code"],
  "redirectUris": ["http://localhost:3011/auth/callback"],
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
access token from the refresh token. The server serves the app with a strict
Content-Security-Policy, so a script injected into the page cannot read the
stored tokens.

When opening the console from another device, serve it over HTTPS. Browsers
expose `crypto.subtle` only in secure contexts, and the PKCE flow needs
SHA-256. `http://localhost` works for local development, but
`http://<raspberry-pi-ip>` is not treated as secure. For a device-accessible
build, point `VITE_API_URL`, `VITE_ISSUER_URL`, `VITE_AUTH_URL`, and
`VITE_OAUTH_REDIRECT_URI` at the HTTPS Pi hostname, or omit the URL values to
use the current origin.

## Checks

```bash
npm run build
npm run lint
```
