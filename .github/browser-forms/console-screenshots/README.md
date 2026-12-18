# Console screenshots

This local tool starts an isolated edge server, seeds neutral demo data through
real admin APIs, signs in through the hosted OAuth login, and captures the console
and hosted login in Chromium. Edge runs no audit relay, so the tool records the
later audit delivery states directly in its temporary SQLite database. It is not invoked by CI. It lives beside the native
form check to reuse its pinned Playwright dependency without another lockfile.

From the worktree root, build the edge binary, both apps and email templates:

```bash
cargo build --locked --no-default-features --features edge
(cd apps/console && npm ci && VITE_API_URL= npm run build)
(cd apps/auth && npm ci && VITE_API_URL= npm run build)
(cd apps/mail && npm ci && npm run export)
(cd .github/browser-forms && npm ci && npx playwright install chromium)
node .github/browser-forms/console-screenshots/run.mjs
```

Node 24 and the toolchain used by the app builds are required. `STARGATE_BIN`,
`AUTH_APP_DIR`, `CONSOLE_APP_DIR` and `TRANSACTIONAL_DIR` can point at other build
artifacts. The auth build must use an empty `VITE_API_URL` (same origin).

The default matrix is every view in light and dark at `desktop` (1440×900) and
`phone` (390×844). Names are exact, comma-separated, and validated before startup:

```bash
node .github/browser-forms/console-screenshots/run.mjs \
  --output target/users-before --view users,users-detail \
  --themes light,dark --widths desktop,phone
```

`--help` lists the options. The default output is `target/console-screenshots`.
Each output directory gets PNG files, `report.json` and `report.md`. Use separate
output directories for concurrent runs. Reports record the source commit, whether the worktree is dirty, listener ports, files,
document-level horizontal overflow (including the overflowing elements), console
errors, uncaught browser errors, HTTP errors and failed network requests. OAuth
sign-in diagnostics are recorded separately. A failure to reach a view exits
nonzero; observed application defects remain visible in the report without
changing the exit code. This allows recording an existing baseline before a UI
change. Inspect both the report and the images.

State, signing keys, SMTP sink and browser scratch files live in a unique directory
under the system temporary directory (`os.tmpdir()`, respecting `TMPDIR`).
The HTTP listeners bind to loopback on free ports; SMTP accepts and discards mail locally. No external service is needed and
demo upstreams are not contacted. Shell settings from `.env.example` are removed
from the server environment. Temporary state and child processes are cleaned up
on success, errors, SIGINT and SIGTERM. SIGKILL cannot run cleanup.

## Maintaining views

`views/` contains one definition file per page. Each definition has `name`, `page`,
`ready(page, data)`, `actions(page, data)`, `themes` and `widths`. Readiness must
wait for real seeded content, not just a page title. Actions select tabs or open
detail panels without mutating demo data. Update that page's file when its UI
structure changes. `shared.mjs` contains the matrix defaults and the current
row-detail action. The runner discovers page files automatically.

## README images

The explicit publication mode writes a fixed set of ten desktop images to
`docs/assets/screenshots/`, overwriting the same stable filenames:

```bash
node .github/browser-forms/console-screenshots/run.mjs --readme
```

These are `home-{light,dark}.png`, `users-detail-{light,dark}.png`,
`gateway-{light,dark}.png`, `ace-document-{light,dark}.png` and
`login-{light,dark}.png`. Only these ten PNG files go into the documentation
directory. Reports stay in `target/console-screenshots`, with image paths relative
to that report directory. This mode cannot be combined with filtering or another
output directory. Review the files before committing images; it does not edit the
project README.
