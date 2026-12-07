import { appPath } from "@/lib/base-path";

export interface ConsoleAppConfig {
  /** Origin of the admin API (`/admin/*`): the origin the Console is served from. */
  apiUrl: string;
  /** OAuth/OIDC issuer: authorize, token, revoke, and logout. */
  issuerUrl: string;
  authUrl: string;
  oauthClientId: string;
  oauthRedirectUri: string;
}

/** The deployment values the server publishes under the Console's path. */
interface ConsoleRuntimeConfig {
  issuer: string;
  authUrl: string;
  clientId: string;
  redirectUri: string;
}

// One image serves the Console on any origin: the server tells the browser
// where the provider and the hosted auth app live, so a deployment needs no
// build-time URLs.
const CONFIG_PATH = appPath("/config.json");

let config: ConsoleAppConfig | null = null;

function required(value: unknown, name: string) {
  if (typeof value !== "string" || !value.trim()) {
    throw new Error(`The Console configuration is missing ${name}`);
  }

  return value.trim();
}

function withoutTrailingSlash(value: string) {
  return value.replace(/\/+$/, "");
}

/**
 * Reads the deployment configuration from the server. Called once before the
 * first render, so every later call can read it synchronously.
 */
export async function loadConsoleAppConfig(): Promise<ConsoleAppConfig> {
  const response = await fetch(CONFIG_PATH, { cache: "no-cache" });
  if (!response.ok) {
    throw new Error(
      `The Console configuration is unavailable (HTTP ${response.status})`,
    );
  }

  const runtime = (await response.json()) as Partial<ConsoleRuntimeConfig>;
  config = {
    apiUrl: window.location.origin,
    issuerUrl: withoutTrailingSlash(required(runtime.issuer, "issuer")),
    authUrl: withoutTrailingSlash(required(runtime.authUrl, "authUrl")),
    oauthClientId: required(runtime.clientId, "clientId"),
    oauthRedirectUri: required(runtime.redirectUri, "redirectUri"),
  };

  return config;
}

export function getConsoleAppConfig(): ConsoleAppConfig {
  if (!config) {
    throw new Error("The Console configuration has not been loaded");
  }

  return config;
}
