# Native form browser check

The hosted auth app submits some forms natively, so a real browser applies rules
that no Rust test and no HtmlUnit-driven conformance suite sees:

- `Referrer-Policy` decides whether a native form post carries its real
  `Origin`. With `no-referrer` Chromium sends `Origin: null`, which the origin
  guard rejects, so the no-JS login and the logout confirmation never work.
- Chromium applies `Content-Security-Policy: form-action` to the redirect that
  follows a form submission, so a restriction on the auth app's pages would
  block the return to a relying party's origin.

`run.mjs` starts Stargate and drives headless Chromium through three cases,
each in its own browser context:

1. The logout confirmation page posts natively to `/oauth/logout/confirm`; the
   `post_logout_redirect_uri` is on another origin.
2. The prerendered login page signs in without JavaScript; the `redirect_uri`
   is on another origin.
3. `response_mode=form_post` posts the authorization response to another origin,
   which then redirects to its own second origin.

Every form post must reach its destination and carry its real origin, never
`null`.

The same runner also checks the built auth app's language and theme precedence,
manual choices across reloads and a new flow, hostile optional hints, and
translation of visible validation and API messages. It samples the first frames
of login, logout and signed-out in both themes and checks browser errors during
hydration. The native login case retries an incorrect password and verifies
that the parked request's presentation hints survive without JavaScript.
Returns to login after social errors and password recovery retain the same
flow across reloads; a new destination or credential link starts another.

## Layout

- `run.mjs` generates a throwaway state directory and self-signed certificates,
  bootstraps the super admin, starts Stargate on `https://127.0.0.1:5443`,
  creates the OAuth client through the admin API, and runs the three cases.
- `relying-party.mjs` serves the client on two HTTPS origins,
  `https://127.0.0.1:5444` and `https://127.0.0.1:5445`, and records every
  request it receives so the check can assert the `Origin` of the form posts.
- `stargate-config.yaml` is the gateway seed of the throwaway instance. The check
  only uses IAM routes, but the server needs an active gateway document.
- `package.json` pins Playwright in `package-lock.json`; the installed Chromium
  build follows that version.

## Run it locally

From the repository root, in this order:

```bash
cargo build --no-default-features --features edge
(cd apps/auth && npm ci && VITE_API_URL= npm run build)
(cd apps/mail && npm ci && npm run export)
(cd .github/browser-forms && npm ci && npx playwright install chromium)
node .github/browser-forms/run.mjs
```

`STARGATE_BIN`, `AUTH_APP_DIR` and `TRANSACTIONAL_DIR` override the three build
artifacts when they live elsewhere (the defaults are `target/debug/stargate`,
`.stargate/apps/auth` and `.stargate/transactional`).

The check listens on fixed ports 5443, 5444 and 5445 and leaves no state behind:
everything lives in a temporary directory, and the server stops at the end. A
failure prints the server's log tail.

## In CI

`.github/workflows/browser-forms.yml` runs the check only when a pull request
changes the auth app, the response headers or origin guard it depends on, the
provider endpoints it posts to, or the check itself
(`.github/paths/browser-forms.txt`). The `Browser forms` summary job reports
success when the check was skipped and fails when it ran and did not pass.
