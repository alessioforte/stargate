import axios, { type AxiosInstance, type AxiosRequestConfig } from "axios";
import {
  isRefreshTransientFailure,
  RequestError,
  retryAfterFromHeaders,
} from "@/lib/errors";
import type { ApiMessageParams } from "./types";
import type { TokenManager } from "./token-manager";

export interface Response<T> {
  error?: boolean;
  message?: string;
  data: T | null;
  headers?: unknown;
  status?: number;
  code?: string;
  type?: string;
  link?: string;
  params?: ApiMessageParams;
  retryAfter?: number;
  renewalFailed?: boolean;
}

interface ErrorResponse {
  error?: string;
  message?: string;
  error_description?: string;
  code?: string;
  type?: string;
  link?: string;
  params?: ApiMessageParams;
}

function failureResponse<T>(
  error: RequestError,
  renewalFailed = false,
): Response<T> {
  return {
    error: true,
    message: error.message,
    data: null,
    status: error.status,
    code: error.code,
    retryAfter: error.retryAfter,
    ...(renewalFailed ? { renewalFailed } : {}),
  };
}

export function errorResponseFromPayload<T>(
  payload: unknown,
  status?: number,
  headers?: unknown,
  fallbackMessage = "Request failed",
): Response<T> {
  const data =
    payload && typeof payload === "object"
      ? (payload as ErrorResponse)
      : undefined;

  return {
    error: true,
    message: data?.error_description ?? data?.message ?? fallbackMessage,
    data: null,
    status,
    headers,
    retryAfter: retryAfterFromHeaders(headers),
    code: data?.code ?? data?.error,
    type: data?.type,
    link: data?.link,
    params: data?.params,
  };
}

export class Http {
  private readonly client: AxiosInstance;
  private readonly tokenManager: TokenManager;

  constructor(baseURL: string, tokenManager: TokenManager) {
    this.client = axios.create({
      baseURL,
      headers: { "Content-Type": "application/json" },
    });
    this.tokenManager = tokenManager;
  }

  async authRequest<T>(config: AxiosRequestConfig): Promise<Response<T>> {
    try {
      const token = await this.tokenManager.ensureValidToken();
      if (!token.ok) {
        if (isRefreshTransientFailure(token.error)) {
          return failureResponse<T>(token.error, true);
        }
        return {
          error: true,
          data: null,
          message: "Unauthorized",
          status: 401,
        };
      }

      const accessToken = this.tokenManager.getAccessToken();
      const response = await this.requestWithToken<T>(config, accessToken);
      if (!response.error || response.status !== 401) {
        return response;
      }

      // Another request may already have refreshed the rejected token.
      const currentToken = this.tokenManager.getAccessToken();
      if (currentToken && currentToken !== accessToken) {
        return this.requestWithToken<T>(config, currentToken);
      }

      const refreshed = await this.tokenManager.refresh();
      if (refreshed.ok) {
        return this.requestWithToken<T>(
          config,
          this.tokenManager.getAccessToken(),
        );
      }
      if (isRefreshTransientFailure(refreshed.error)) {
        return failureResponse<T>(refreshed.error, true);
      }

      return response;
    } catch (error: unknown) {
      return this.handleError<T>(error);
    }
  }

  async request<T>(config: AxiosRequestConfig): Promise<Response<T>> {
    try {
      const { data, status, headers } = await this.client.request<T>(config);
      return { data, status, headers };
    } catch (error: unknown) {
      return this.handleError<T>(error);
    }
  }

  private requestWithToken<T>(
    config: AxiosRequestConfig,
    accessToken: string | null,
  ): Promise<Response<T>> {
    return this.request<T>({
      ...config,
      headers: { ...config.headers, Authorization: `Bearer ${accessToken}` },
    });
  }

  private handleError<T>(error: unknown): Response<T> {
    if (error instanceof RequestError) {
      return failureResponse<T>(error);
    }

    const response = axios.isAxiosError<ErrorResponse>(error)
      ? error.response
      : undefined;

    return errorResponseFromPayload<T>(
      response?.data,
      response?.status,
      response?.headers,
      error instanceof Error ? error.message : "Request failed",
    );
  }
}
