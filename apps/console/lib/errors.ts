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

const TRANSIENT_STATUSES = new Set([502, 503, 504]);

/**
 * Classifies failed requests in one place: a missing status is a network
 * failure and 502/503/504 are transient. Everything else, including 401 and
 * OAuth 400 responses, is definitive.
 */
export function isTransientFailure(failure: { status?: number }): boolean {
  const status = failure.status;
  return status === undefined || TRANSIENT_STATUSES.has(status);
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
