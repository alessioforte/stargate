// Drives the hosted auth app's native forms in headless Chromium, end to end.
//
// A rule that only a browser applies can break the forms while every Rust test
// and the OIDC conformance suite (HtmlUnit) stay green: `Referrer-Policy`
// decides whether a native form post carries the real `Origin` the origin
// guard checks, and Chromium applies `Content-Security-Policy: form-action`
// to the redirect that follows a form submission. This check therefore runs a
// real browser against a real server and a relying party on other origins.
//
// Three cases, each in its own browser context:
//
//   1. The logout confirmation page posts natively to /oauth/logout/confirm,
//      and the post_logout_redirect_uri is on another origin.
//   2. The prerendered login page signs in without JavaScript, and the
//      redirect_uri is on another origin.
//   3. The form_post authorization response posts to another origin, which
//      then redirects to its own second origin.
//
// Every cross-origin post must carry its real origin, never `null`.
//
// Run it locally from the repository root after building everything it needs
// (see README.md):
//
//   cargo build --no-default-features --features edge
//   (cd apps/auth && npm ci && VITE_API_URL= npm run build)
//   (cd apps/mail && npm ci && npm run export)
//   (cd .github/browser-forms && npm ci && npx playwright install chromium)
//   node .github/browser-forms/run.mjs

import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import {
  cpSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { startRelyingParty } from "./relying-party.mjs";
import { checkAppearance } from "./appearance.mjs";

// Both servers use self-signed certificates. The browser ignores certificate
// errors, and the harness's own setup requests go through fetch.
process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "../..");
const stargateBin = path.resolve(
  process.env.STARGATE_BIN ?? path.join(repoRoot, "target/debug/stargate"),
);
const authAppDir = path.resolve(
  process.env.AUTH_APP_DIR ?? path.join(repoRoot, ".stargate/apps/auth"),
);
const transactionalDir = path.resolve(
  process.env.TRANSACTIONAL_DIR ??
    path.join(repoRoot, ".stargate/transactional"),
);

const ISSUER = "https://127.0.0.1:5443";
const RP_A = "https://127.0.0.1:5444";
const RP_B = "https://127.0.0.1:5445";

const USER = {
  email: "browser-forms@example.com",
  password: "Blue-Harbor-7319!",
  name: "Browser Forms",
  nickname: "browser-forms",
};
const CLIENT_ID = "browser-forms";
// A public client always needs PKCE. The code is never redeemed here.
const CODE_CHALLENGE = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFG";

const workDir = mkdtempSync(path.join(tmpdir(), "stargate-browser-forms-"));
// State lives only under the harness directory, whatever the shell exports.
const stateDir = path.join(workDir, ".stargate");
let server = null;

try {
  const tls = generateCertificates(workDir);
  prepareState();
  bootstrapAdmin();
  server = startStargate();
  await waitForServer(server);

  await createClient(await superAdminToken());

  const relyingParty = await startRelyingParty({
    tls,
    originA: RP_A,
    originB: RP_B,
  });
  let browser = null;
  try {
    browser = await chromium.launch();
    await logoutConfirmation(browser);
    await nativeLogin(browser);
    await formPost(browser, relyingParty);
    await checkAppearance(
      browser,
      ISSUER,
      authorizeUrl({
        redirectUri: `${RP_A}/login-cb`,
        state: "appearance-state",
      }),
    );
  } finally {
    if (browser) {
      await browser.close();
    }
    await relyingParty.close();
  }

  console.log(
    "native forms: logout, no-JS login and form_post reached their origins",
  );
} catch (error) {
  if (server) {
    console.error(`\n--- stargate output ---\n${server.logs()}`);
  }
  throw error;
} finally {
  if (server) {
    await stop(server.child);
  }
  rmSync(workDir, { recursive: true, force: true });
}

/** Case 1: the logout confirmation page posts natively to the provider. */
async function logoutConfirmation(browser) {
  const context = await newContext(browser);
  try {
    await signInInBrowser(context);
    const page = await context.newPage();
    const posts = watchPosts(page);

    await page.goto(
      `${ISSUER}/oauth/logout?${query({
        client_id: CLIENT_ID,
        post_logout_redirect_uri: `${RP_A}/logout-cb`,
        state: "logout-state",
      })}`,
    );
    assert.equal(
      new URL(page.url()).pathname,
      "/auth/logout",
      "the logout request should park on the confirmation page",
    );

    const confirmation = page.waitForResponse(
      (response) =>
        response.request().method() === "POST" &&
        new URL(response.url()).pathname === "/oauth/logout/confirm",
    );
    await page.locator('form button[value="logout"]').click();
    const confirmed = await confirmation;
    assert.equal(
      confirmed.status(),
      303,
      `the logout confirmation answered ${confirmed.status()}`,
    );

    const url = new URL(page.url());
    assert.equal(url.origin, RP_A, `the browser stopped at ${url}`);
    assert.equal(url.pathname, "/logout-cb");
    assert.equal(
      url.searchParams.get("state"),
      "logout-state",
      "the post_logout_redirect_uri should keep the state",
    );
    assertOrigin(posts, "/oauth/logout/confirm", "logout confirmation");
    await page.locator("#logout-cb").waitFor();
  } finally {
    await context.close();
  }
}

/** Case 2: the prerendered login page signs in without JavaScript. */
async function nativeLogin(browser) {
  const context = await newContext(browser, { javaScriptEnabled: false });
  try {
    const page = await context.newPage();
    const posts = watchPosts(page);

    await page.goto(
      `${authorizeUrl({ redirectUri: `${RP_A}/login-cb`, state: "login-state" })}&ui_locales=fr%20it-IT%20en&color_scheme=dark`,
    );
    assert.equal(
      new URL(page.url()).pathname,
      "/auth/login",
      "an anonymous authorization request should reach the login page",
    );

    const loginPage = new URL(page.url());
    assert.equal(loginPage.searchParams.get("ui_locales"), "it");
    assert.equal(loginPage.searchParams.get("color_scheme"), "dark");
    await page.fill('input[name="username"]', USER.email);
    await page.fill('input[name="password"]', "Incorrect-Password-9281!");
    await page.locator('button[type="submit"]').click();
    const retry = new URL(page.url());
    for (const name of ["return_to", "ui_locales", "color_scheme", "flow"]) {
      assert.equal(
        retry.searchParams.get(name),
        loginPage.searchParams.get(name),
      );
    }
    assert.equal(retry.searchParams.get("error"), "invalid_credentials");

    await page.fill('input[name="username"]', USER.email);
    await page.fill('input[name="password"]', USER.password);
    await page.locator('button[type="submit"]').click();

    const landed = new URL(page.url());
    assert.equal(landed.origin, RP_A, `the no-JS login stopped at ${landed}`);
    assert.equal(landed.pathname, "/login-cb");
    assert.equal(
      landed.searchParams.get("state"),
      "login-state",
      "the redirect_uri should keep the state",
    );
    const code = landed.searchParams.get("code");
    assert.ok(code, "the redirect_uri should receive an authorization code");
    assert.equal(await page.locator("#code").textContent(), code);
    assertOrigin(posts, "/oauth/login", "no-JS login");
  } finally {
    await context.close();
  }
}

/** Case 3: form_post to another origin, then a redirect to a second origin. */
async function formPost(browser, relyingParty) {
  const context = await newContext(browser);
  try {
    await signInInBrowser(context);
    const page = await context.newPage();
    const posts = watchPosts(page);

    const destination = page.waitForURL(
      (url) => url.origin === RP_B && url.pathname === "/done",
    );
    await page.goto(
      authorizeUrl({
        redirectUri: `${RP_A}/form-post-cb`,
        state: "form-state",
        responseMode: "form_post",
      }),
      { waitUntil: "commit" },
    );
    await destination;

    const url = new URL(page.url());
    assert.equal(
      url.searchParams.get("state"),
      "form-state",
      "the form_post should carry the state through the redirect",
    );
    assert.ok(
      url.searchParams.get("code"),
      "the form_post should carry an authorization code",
    );
    await page.locator("#done").waitFor();

    const post = relyingParty.requests.find(
      (request) =>
        request.method === "POST" && request.path === "/form-post-cb",
    );
    assert.ok(post, "the form_post page should post to the relying party");
    assert.equal(
      post.origin,
      ISSUER,
      `the form_post carried Origin ${post.origin}`,
    );
    assert.equal(new URLSearchParams(post.body).get("state"), "form-state");
    assertOrigin(posts, "/form-post-cb", "form_post");
  } finally {
    await context.close();
  }
}

function authorizeUrl({ redirectUri, state, responseMode = "query" }) {
  return `${ISSUER}/oauth/authorize?${query({
    response_type: "code",
    client_id: CLIENT_ID,
    redirect_uri: redirectUri,
    scope: "openid",
    state,
    response_mode: responseMode,
    code_challenge: CODE_CHALLENGE,
    code_challenge_method: "S256",
  })}`;
}

function query(fields) {
  return new URLSearchParams(fields).toString();
}

function newContext(browser, options = {}) {
  return browser.newContext({ ignoreHTTPSErrors: true, ...options });
}

/** Signs in through the context's request client, so its cookie jar carries a session. */
async function signInInBrowser(context) {
  const response = await context.request.post(`${ISSUER}/account/login`, {
    data: { username: USER.email, password: USER.password },
  });
  assert.ok(response.ok(), `account login failed with ${response.status()}`);
  return (await response.json()).accessToken;
}

/** The same login outside a browser, for the setup calls. */
async function superAdminToken() {
  const response = await fetch(`${ISSUER}/account/login`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ username: USER.email, password: USER.password }),
  });
  assert.ok(response.ok, `account login failed with ${response.status}`);
  return (await response.json()).accessToken;
}

async function createClient(accessToken) {
  const response = await fetch(`${ISSUER}/admin/oauth/clients`, {
    method: "POST",
    headers: {
      authorization: `Bearer ${accessToken}`,
      "content-type": "application/json",
    },
    body: JSON.stringify({
      clientId: CLIENT_ID,
      name: "Browser forms",
      tokenEndpointAuthMethod: "none",
      grantTypes: ["authorization_code"],
      responseTypes: ["code"],
      redirectUris: [`${RP_A}/login-cb`, `${RP_A}/form-post-cb`],
      postLogoutRedirectUris: [`${RP_A}/logout-cb`],
      scopes: ["openid"],
      attrs: { first_party: true },
    }),
  });
  assert.ok(
    response.ok,
    `client creation failed with ${response.status}: ${await response.text()}`,
  );
}

function watchPosts(page) {
  const posts = [];
  page.on("request", (request) => {
    if (request.method() === "POST") {
      posts.push({
        url: request.url(),
        origin: request.headers()["origin"] ?? null,
      });
    }
  });
  return posts;
}

function assertOrigin(posts, pathname, scenario) {
  const post = posts.find(
    (candidate) => new URL(candidate.url).pathname === pathname,
  );
  assert.ok(post, `${scenario}: no POST to ${pathname}`);
  assert.equal(
    post.origin,
    ISSUER,
    `${scenario}: POST to ${pathname} carried Origin ${post.origin}`,
  );
}

function generateCertificates(dir) {
  const key = path.join(dir, "tls-key.pem");
  const cert = path.join(dir, "tls-cert.pem");
  const result = spawnSync(
    "openssl",
    [
      "req",
      "-x509",
      "-newkey",
      "rsa:2048",
      "-nodes",
      "-days",
      "1",
      "-subj",
      "/CN=127.0.0.1",
      "-keyout",
      key,
      "-out",
      cert,
    ],
    { encoding: "utf8" },
  );
  assert.equal(result.status, 0, `openssl failed:\n${result.stderr}`);
  return { key: readFileSync(key), cert: readFileSync(cert) };
}

function prepareState() {
  mkdirSync(stateDir, { recursive: true });
  copyFileSync(
    path.join(here, "stargate-config.yaml"),
    path.join(stateDir, "config.yaml"),
  );
  assert.ok(
    existsSync(path.join(authAppDir, "login.html")),
    `no auth app build at ${authAppDir}; run npm run build in apps/auth`,
  );
  assert.ok(
    existsSync(transactionalDir),
    `no email templates at ${transactionalDir}; run npm run export in apps/mail`,
  );
  cpSync(transactionalDir, path.join(stateDir, "transactional"), {
    recursive: true,
  });
}

function stateEnvironment() {
  return { DATA_PATH: stateDir, CONFIG_PATH: stateDir };
}

function bootstrapAdmin() {
  const result = spawnSync(
    stargateBin,
    [
      "admin",
      "bootstrap",
      "--email",
      USER.email,
      "--password",
      USER.password,
      "--name",
      USER.name,
      "--nickname",
      USER.nickname,
    ],
    {
      cwd: workDir,
      env: { ...process.env, ...stateEnvironment() },
      encoding: "utf8",
    },
  );
  assert.equal(
    result.status,
    0,
    `admin bootstrap failed:\n${result.stdout}\n${result.stderr}`,
  );
}

function startStargate() {
  const child = spawn(stargateBin, [], {
    cwd: workDir,
    env: {
      ...process.env,
      ...stateEnvironment(),
      PORT: "5443",
      TLS_ENABLED: "true",
      TLS_CERT: path.join(workDir, "tls-cert.pem"),
      TLS_KEY: path.join(workDir, "tls-key.pem"),
      JWT_ISSUER: ISSUER,
      MFA_MODE: "off",
      AUTH_APP_DIR: authAppDir,
      SERVER_DRAIN_DELAY_SECS: "0",
      SERVER_SHUTDOWN_TIMEOUT_SECS: "5",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let output = "";
  const append = (chunk) => {
    output = (output + chunk).slice(-200_000);
  };
  child.stdout.setEncoding("utf8");
  child.stderr.setEncoding("utf8");
  child.stdout.on("data", append);
  child.stderr.on("data", append);
  return { child, logs: () => output };
}

async function waitForServer(process) {
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    if (process.child.exitCode !== null) {
      throw new Error("stargate exited before becoming ready");
    }
    try {
      const response = await fetch(`${ISSUER}/readyz`);
      if (response.ok) {
        return;
      }
    } catch {
      // The listener is not accepting yet.
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  throw new Error("stargate did not become ready within 60 seconds");
}

function stop(child) {
  return new Promise((resolve) => {
    if (child.exitCode !== null) {
      resolve();
      return;
    }
    const kill = setTimeout(() => child.kill("SIGKILL"), 10_000);
    child.once("exit", () => {
      clearTimeout(kill);
      resolve();
    });
    child.kill("SIGTERM");
  });
}
