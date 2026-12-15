export interface RequestErrorOptions {
  status?: number;
  code?: string;
  retryAfter?: number;
}

/** An HTTP or network failure that keeps its protocol details. */
export class RequestError extends Error {
  readonly status?: number;
  readonly code?: string;
  readonly retryAfter?: number;

  constructor(message: string, options: RequestErrorOptions = {}) {
    super(message);
    this.name = "RequestError";
    this.status = options.status;
    this.code = options.code;
    this.retryAfter = options.retryAfter;
  }
}

export const DEFAULT_RETRY_AFTER_SECONDS = 10;

const REFRESH_DEFINITIVE_STATUSES = new Set([400, 401]);

/**
 * Classifies a failed token refresh: a 400 or 401 response, or a missing
 * refresh token, ends the session. Every other failure, including 429, server
 * errors and network failures, is transient and keeps the stored tokens so the
 * next request can retry.
 */
export function isRefreshTransientFailure(failure: {
  status?: number;
  code?: string;
}): boolean {
  if (failure.code === "missing_refresh_token") return false;
  const status = failure.status;
  return status === undefined || !REFRESH_DEFINITIVE_STATUSES.has(status);
}

/**
 * Classifies a failed admin API call: network failures, 429 and every 5xx are
 * transient. Every other status, including 401 and 403, is definitive.
 */
export function isAdminApiTransientFailure(failure: {
  status?: number;
}): boolean {
  const status = failure.status;
  return (
    status === undefined || status === 429 || (status >= 500 && status <= 599)
  );
}

export function parseRetryAfter(value: unknown): number | undefined {
  if (typeof value === "number") {
    return Number.isFinite(value) && value >= 0 ? value : undefined;
  }
  if (typeof value !== "string") return undefined;

  const trimmed = value.trim();
  if (!trimmed) return undefined;

  const seconds = Number(trimmed);
  if (Number.isFinite(seconds) && seconds >= 0) return seconds;

  const date = Date.parse(trimmed);
  if (Number.isNaN(date)) return undefined;
  return Math.max(0, Math.ceil((date - Date.now()) / 1000));
}

export function retryAfterFromHeaders(headers: unknown): number | undefined {
  if (!headers || typeof headers !== "object") return undefined;

  const getter = (headers as { get?: unknown }).get;
  if (typeof getter === "function") {
    return parseRetryAfter(
      (getter as (name: string) => unknown).call(headers, "retry-after"),
    );
  }

  const record = headers as Record<string, unknown>;
  return parseRetryAfter(record["retry-after"] ?? record["Retry-After"]);
}
