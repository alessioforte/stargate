import { getConsoleAppConfig } from "@/lib/env";
import { parseRetryAfter, RequestError } from "@/lib/errors";

export interface OAuthConfig {
  issuerUrl: string;
  authUrl: string;
  clientId: string;
  redirectUri: string;
  scope: string;
}

export interface OAuthRequestState {
  codeVerifier: string;
  returnPath: string;
  state: string;
}

export interface OAuthTokenResponse {
  access_token: string;
  expires_in: number;
  id_token?: string;
  refresh_token?: string;
  scope?: string;
  token_type: string;
}

const OAUTH_REQUEST_KEY = "stargate.console.oauth.request";
const AUTH_STORAGE_KEY = "auth";
const DEFAULT_SCOPE = "openid email profile offline_access";
const WEB_CRYPTO_UNAVAILABLE_MESSAGE =
  "Stargate Console sign-in requires Web Crypto SHA-256 for OAuth PKCE. Open the console over HTTPS, or use localhost when working on the same machine.";

function webCryptoUnavailableMessage() {
  const insecureContext =
    typeof window.isSecureContext === "boolean" && !window.isSecureContext;
  const detail = insecureContext
    ? "The current page is not a secure browser context."
    : "This browser does not expose crypto.subtle.digest.";

  return `${WEB_CRYPTO_UNAVAILABLE_MESSAGE} ${detail}`;
}

function getBrowserCrypto() {
  const browserCrypto = window.crypto;

  if (!browserCrypto?.getRandomValues || !browserCrypto.subtle?.digest) {
    throw new Error(webCryptoUnavailableMessage());
  }

  return browserCrypto;
}

function base64UrlEncode(bytes: ArrayBuffer) {
  const binary = String.fromCharCode(...new Uint8Array(bytes));
  return btoa(binary)
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/g, "");
}

function randomString(byteLength = 32) {
  const browserCrypto = getBrowserCrypto();
  const bytes = new Uint8Array(byteLength);
  browserCrypto.getRandomValues(bytes);
  return base64UrlEncode(bytes.buffer);
}

async function sha256(value: string) {
  const browserCrypto = getBrowserCrypto();
  const bytes = new TextEncoder().encode(value);
  return browserCrypto.subtle.digest("SHA-256", bytes);
}

export function getOAuthConfig(): OAuthConfig {
  const config = getConsoleAppConfig();

  return {
    issuerUrl: config.issuerUrl,
    authUrl: config.authUrl,
    clientId: config.oauthClientId,
    redirectUri: config.oauthRedirectUri,
    scope: DEFAULT_SCOPE,
  };
}

/**
 * The access token lives only in this module's memory: a script injected into
 * the page cannot read it back from storage, and a reload fetches a new one
 * with the refresh token. The refresh token and the ID token (needed for
 * RP-Initiated Logout) stay in `sessionStorage`, scoped to this tab.
 */
let accessToken: string | null = null;

interface PersistedTokens {
  refresh_token?: string;
  id_token?: string;
}

function clearPersistedTokens() {
  window.sessionStorage.removeItem(AUTH_STORAGE_KEY);
}

function readPersistedTokens(): PersistedTokens | null {
  try {
    const raw = window.sessionStorage.getItem(AUTH_STORAGE_KEY);
    return raw ? (JSON.parse(raw) as PersistedTokens) : null;
  } catch {
    clearPersistedTokens();
    return null;
  }
}

/** The in-memory access token, `null` before sign-in and after a reload. */
export function getAccessToken(): string | null {
  return accessToken;
}

/**
 * The tokens this module can use now: the in-memory access token plus the
 * refresh and ID tokens persisted for this tab.
 */
export function getStoredTokens(): OAuthTokenResponse | null {
  const persisted = readPersistedTokens();
  if (!persisted && !accessToken) {
    return null;
  }

  return {
    ...persisted,
    access_token: accessToken ?? "",
    expires_in: 0,
    token_type: "Bearer",
  };
}

export function storeTokens(tokens: OAuthTokenResponse) {
  accessToken = tokens.access_token;
  clearPersistedTokens();
  const persisted: PersistedTokens = {};
  if (tokens.refresh_token) persisted.refresh_token = tokens.refresh_token;
  if (tokens.id_token) persisted.id_token = tokens.id_token;
  if (persisted.refresh_token || persisted.id_token) {
    window.sessionStorage.setItem(AUTH_STORAGE_KEY, JSON.stringify(persisted));
  }
}

export function clearTokens() {
  accessToken = null;
  clearPersistedTokens();
}

export function storeOAuthRequest(request: OAuthRequestState) {
  window.sessionStorage.setItem(OAUTH_REQUEST_KEY, JSON.stringify(request));
}

export function getOAuthRequest(): OAuthRequestState | null {
  try {
    const raw = window.sessionStorage.getItem(OAUTH_REQUEST_KEY);
    return raw ? (JSON.parse(raw) as OAuthRequestState) : null;
  } catch {
    window.sessionStorage.removeItem(OAUTH_REQUEST_KEY);
    return null;
  }
}

export function clearOAuthRequest() {
  window.sessionStorage.removeItem(OAUTH_REQUEST_KEY);
}

function uiPreferences(language: string) {
  return {
    ui_locales: language === "it" ? "it" : "en",
    color_scheme:
      document.documentElement.getAttribute("data-mantine-color-scheme") ===
      "dark"
        ? "dark"
        : "light",
  };
}

export async function buildAuthorizeUrl(returnPath: string, language: string) {
  const config = getOAuthConfig();
  const codeVerifier = randomString(64);
  const codeChallenge = base64UrlEncode(await sha256(codeVerifier));
  const state = randomString(32);

  storeOAuthRequest({
    codeVerifier,
    returnPath,
    state,
  });

  const params = new URLSearchParams({
    response_type: "code",
    client_id: config.clientId,
    redirect_uri: config.redirectUri,
    scope: config.scope,
    state,
    code_challenge: codeChallenge,
    code_challenge_method: "S256",
    ...uiPreferences(language),
  });

  return `${config.issuerUrl}/oauth/authorize?${params.toString()}`;
}

function authAppUrl(authUrl: string, path: string) {
  const base = authUrl.endsWith("/") ? authUrl : `${authUrl}/`;
  return new URL(path.replace(/^\/+/, ""), base);
}

export async function redirectToHostedLogin(
  returnPath: string,
  language: string,
) {
  const config = getOAuthConfig();
  const authorizeUrl = await buildAuthorizeUrl(returnPath, language);
  const loginUrl = authAppUrl(config.authUrl, "/login");
  loginUrl.searchParams.set("return_to", authorizeUrl);
  for (const [name, value] of Object.entries(uiPreferences(language))) {
    loginUrl.searchParams.set(name, value);
  }
  loginUrl.searchParams.set(
    "flow",
    new URL(authorizeUrl).searchParams.get("state")!,
  );
  window.location.assign(loginUrl.toString());
}

async function postTokenRequest(
  config: OAuthConfig,
  body: URLSearchParams,
): Promise<OAuthTokenResponse> {
  let response: Response;
  try {
    response = await fetch(`${config.issuerUrl}/oauth/token`, {
      method: "POST",
      headers: {
        "Content-Type": "application/x-www-form-urlencoded",
      },
      body,
    });
  } catch (error: unknown) {
    throw new RequestError(
      error instanceof Error ? error.message : "OAuth token request failed",
    );
  }

  if (!response.ok) {
    const error = (await response.json().catch(() => null)) as {
      error?: string;
      error_description?: string;
      message?: string;
    } | null;
    throw new RequestError(
      error?.error_description ??
        error?.message ??
        error?.error ??
        "OAuth token request failed",
      {
        status: response.status,
        code: error?.error,
        retryAfter: parseRetryAfter(response.headers.get("Retry-After")),
      },
    );
  }

  return response.json() as Promise<OAuthTokenResponse>;
}

export function exchangeAuthorizationCode(code: string, codeVerifier: string) {
  const config = getOAuthConfig();
  return postTokenRequest(
    config,
    new URLSearchParams({
      grant_type: "authorization_code",
      client_id: config.clientId,
      redirect_uri: config.redirectUri,
      code,
      code_verifier: codeVerifier,
    }),
  );
}

export function refreshAccessToken(refreshToken: string) {
  const config = getOAuthConfig();
  return postTokenRequest(
    config,
    new URLSearchParams({
      grant_type: "refresh_token",
      client_id: config.clientId,
      refresh_token: refreshToken,
    }),
  );
}

export async function revokeToken(token: string, tokenTypeHint?: string) {
  const config = getOAuthConfig();
  const body = new URLSearchParams({
    token,
    client_id: config.clientId,
  });

  if (tokenTypeHint) {
    body.set("token_type_hint", tokenTypeHint);
  }

  const response = await fetch(`${config.issuerUrl}/oauth/revoke`, {
    method: "POST",
    headers: {
      "Content-Type": "application/x-www-form-urlencoded",
    },
    body,
  });

  if (!response.ok) {
    const error = (await response.json().catch(() => null)) as {
      error?: string;
      error_description?: string;
      message?: string;
    } | null;
    throw new Error(
      error?.error_description ??
        error?.message ??
        error?.error ??
        "OAuth revoke request failed",
    );
  }
}

/**
 * The Console root, registered as the client's post_logout_redirect_uri by
 * `admin bootstrap`: the callback URI without `/auth/callback`.
 */
function postLogoutRedirectUri(redirectUri: string) {
  const callback = "/auth/callback";
  return redirectUri.endsWith(callback)
    ? `${redirectUri.slice(0, -callback.length)}/`
    : null;
}

/** OpenID Connect RP-Initiated Logout request for the stored ID token. */
export function buildEndSessionUrl(idToken: string) {
  const config = getOAuthConfig();
  const params = new URLSearchParams({
    id_token_hint: idToken,
    client_id: config.clientId,
  });
  const postLogout = postLogoutRedirectUri(config.redirectUri);
  if (postLogout) {
    params.set("post_logout_redirect_uri", postLogout);
  }
  return `${config.issuerUrl}/oauth/logout?${params.toString()}`;
}

export async function logoutAndRedirect(returnPath: string, language: string) {
  const tokens = getStoredTokens();

  if (tokens?.refresh_token) {
    await revokeToken(tokens.refresh_token, "refresh_token").catch(() => null);
  }

  clearTokens();
  clearOAuthRequest();
  // Ending the Stargate sign-in session too, so the next visit signs in
  // again instead of silently reusing it. The provider sends the browser
  // back to the Console root.
  if (tokens?.id_token) {
    window.location.assign(buildEndSessionUrl(tokens.id_token));
    return;
  }
  await redirectToHostedLogin(returnPath, language);
}
