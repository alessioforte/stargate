import { isRefreshTransientFailure, RequestError } from "@/lib/errors";
import { getTokenExpiry } from "./jwt";
import {
  getAccessToken,
  getStoredTokens,
  refreshAccessToken,
  storeTokens,
} from "@/lib/oauth";

const REFRESH_BUFFER_SECONDS = 60;

export type TokenResult = { ok: true } | { ok: false; error: RequestError };

export class TokenManager {
  private refreshPromise: Promise<TokenResult> | null = null;
  private readonly onRefreshFailure?: () => void;

  constructor(onRefreshFailure?: () => void) {
    this.onRefreshFailure = onRefreshFailure;
  }

  async ensureValidToken(): Promise<TokenResult> {
    const accessToken = this.getAccessToken();
    // A reload leaves the access token only in memory: recover the session
    // with the refresh token kept for this tab.
    if (!accessToken) return this.refresh();

    const expiresAt = getTokenExpiry(accessToken);
    const now = Math.floor(Date.now() / 1000);
    if (expiresAt !== null && expiresAt - now > REFRESH_BUFFER_SECONDS) {
      return { ok: true };
    }

    return this.refresh();
  }

  async refresh(): Promise<TokenResult> {
    // Concurrent requests share one refresh because refresh tokens rotate.
    if (this.refreshPromise) return this.refreshPromise;

    this.refreshPromise = this.performRefresh();

    try {
      return await this.refreshPromise;
    } finally {
      this.refreshPromise = null;
    }
  }

  getAccessToken(): string | null {
    return getAccessToken();
  }

  private async performRefresh(): Promise<TokenResult> {
    const tokens = getStoredTokens();
    const refreshToken = tokens?.refresh_token;
    if (!refreshToken) {
      this.onRefreshFailure?.();
      return {
        ok: false,
        error: new RequestError("No refresh token is stored for this tab", {
          status: 401,
          code: "missing_refresh_token",
        }),
      };
    }

    try {
      const refreshed = await refreshAccessToken(refreshToken);
      storeTokens({
        ...tokens,
        ...refreshed,
        refresh_token: refreshed.refresh_token ?? refreshToken,
      });
      return { ok: true };
    } catch (error: unknown) {
      const failure =
        error instanceof RequestError
          ? error
          : new RequestError(
              error instanceof Error
                ? error.message
                : "OAuth token request failed",
            );
      // A transient failure keeps the tokens so the next request can retry;
      // only a definitive failure ends the session.
      if (!isRefreshTransientFailure(failure)) {
        this.onRefreshFailure?.();
      }
      return { ok: false, error: failure };
    }
  }
}
