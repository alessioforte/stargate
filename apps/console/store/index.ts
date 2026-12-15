import { create } from "zustand";
import type { StateCreator } from "zustand";
import { devtools } from "zustand/middleware";
import {
  clearOAuthRequest,
  clearTokens,
  exchangeAuthorizationCode,
  getAccessToken,
  getOAuthRequest,
  getStoredTokens,
  logoutAndRedirect,
  redirectToHostedLogin,
  storeTokens,
} from "@/lib/oauth";
import {
  DEFAULT_RETRY_AFTER_SECONDS,
  isAdminApiTransientFailure,
} from "@/lib/errors";
import services from "@/services";
import type { Response as ApiResponse } from "@/services/http";
import { getTokenExpiry } from "@/services/jwt";
import type {
  AccessControlRulesResponse,
  AdminKey,
  AdminHealth,
  AdminMe,
  AdminOverview,
  AdminSessionPage,
  ApiKey,
  ApiKeyQuery,
  Configuration,
  ConfigurationDocument,
  CreateAdminKeyRequest,
  CreateAdminKeyResponse,
  CreateApiKeyRequest,
  CreateApiKeyResponse,
  CreateOAuthClientRequest,
  CreateOAuthClientResponse,
  List,
  ListAdminSessionsQuery,
  MessageResponse,
  OAuthClient,
  Organization,
  OutboxEvent,
  ServiceAccount,
  User,
  UserInvitation,
  Query,
  SearchQuery,
  UsersQuery,
  CursorList,
  JsonValue,
  CreateOrganizationRequest,
  CreateServiceAccountRequest,
  CreateUserRequest,
  CreateUserInvitationRequest,
  UpdateAdminKeyRequest,
  RotateOAuthClientSecretResponse,
  UpdateOAuthClientRequest,
  UpdateOrganizationRequest,
  UpdateServiceAccountRequest,
  UpdateUserRequest,
  UpdateAccessControlRulesRequest,
  UserOrganization,
  ValidateAccessControlRulesRequest,
  ValidateAccessControlRulesResponse,
  EvaluateAccessControlRequest,
  EvaluateAccessControlResponse,
  EvaluateAccessControlCapabilitiesRequest,
  EvaluateAccessControlCapabilitiesResponse,
} from "@/services/types";
import { showNotification } from "@/components";
import type {
  Actions,
  AdminSessionResult,
  AdminStatus,
  OAuthCallbackParams,
  OAuthCallbackResult,
  SelectOption,
  State,
} from "./types";
import { StoreItem } from "./item";
import Settings from "./settings";
import {
  registerApiMessageCatalog,
  resolveApiMessage,
} from "@/i18n/api-messages";
import { translate } from "@/i18n";

const initialState: State = {
  adminError: null,
  adminErrorTemporary: false,
  adminReturnPath: "/",
  adminSessionStatus: "checking",
  adminSessionWarning: false,
  adminHealth: new StoreItem<AdminHealth>(null),
  adminMe: null,
  adminOverview: new StoreItem<AdminOverview>(null),
  adminSessions: new StoreItem<AdminSessionPage>(null),
  adminSessionsQuery: {},
  adminStatus: null,
  message: null,
  loading: false,
  language: Settings.get("language", "en"),

  accessControlRules: new StoreItem<AccessControlRulesResponse>(null),
  accessControlValidation: new StoreItem<ValidateAccessControlRulesResponse>(
    null,
  ),
  accessControlEvaluation: new StoreItem<EvaluateAccessControlResponse>(null),
  accessControlCapabilitiesEvaluation:
    new StoreItem<EvaluateAccessControlCapabilitiesResponse>(null),
  adminKeys: new StoreItem<List<AdminKey>>(null),
  adminKeysQuery: {},
  apiKeys: new StoreItem<CursorList<ApiKey>>(null),
  apiKeysQuery: {},
  configuration: new StoreItem<ConfigurationDocument>(null),
  configurationConflict: null,
  accessControlRulesConflict: null,
  oauthClients: new StoreItem<CursorList<OAuthClient>>(null),
  oauthClientsQuery: {},
  organizations: new StoreItem<CursorList<Organization>>(null),
  organizationsQuery: {},
  serviceAccounts: new StoreItem<CursorList<ServiceAccount>>(null),
  serviceAccountsQuery: {},
  users: new StoreItem<CursorList<User>>(null),
  usersQuery: {},
  userInvitations: new StoreItem<CursorList<UserInvitation>>(null),
  userInvitationsQuery: {},
  userOrganizations: new StoreItem<UserOrganization[], string>(null, null),
  superAdminUsers: new StoreItem<List<User>>(null),
  outboxEvents: new StoreItem<List<OutboxEvent>>(null),
  outboxEventsQuery: {},
  selectedOutboxEvent: new StoreItem<OutboxEvent>(null),
};

function tokenIsValid(
  accessToken: string | null | undefined,
): accessToken is string {
  if (!accessToken) return false;

  const expiresAt = getTokenExpiry(accessToken);
  if (!expiresAt) return false;

  const nowSeconds = Math.floor(Date.now() / 1000);
  return expiresAt - nowSeconds > 30;
}

function mapAdminHealth(health: AdminHealth | null): AdminStatus | null {
  if (!health) return null;

  const storeStatus =
    health.redis?.status ?? (health.store ? "memory" : "unknown");

  return {
    apiName: health.name,
    databaseStatus: health.database?.status ?? "unknown",
    status: health.status,
    storeStatus,
    version: health.version,
  };
}

function accessControlValidationFromRules(
  response: AccessControlRulesResponse,
): ValidateAccessControlRulesResponse {
  return {
    diagnostics: response.diagnostics,
    rules: response.rules,
    valid: response.valid,
  };
}

function errorMessage(error: unknown, fallback: string) {
  return error instanceof Error ? error.message : fallback;
}

function notificationText(
  locale: string,
  key: string,
  values?: Record<string, string | number>,
) {
  return translate(locale, `notifications.${key}`, values);
}

function showStoreNotification(
  locale: string,
  type: "error" | "success" | "warning",
  message: string,
  autoClose?: number | boolean,
) {
  showNotification({
    type,
    title: translate(locale, type),
    message,
    autoClose,
  });
}

async function localizedApiResponse<T>(
  locale: string,
  request: Promise<ApiResponse<T>>,
): Promise<ApiResponse<T>> {
  const response = await request;
  if (!response.code) {
    const data = response.data;
    if (
      data &&
      typeof data === "object" &&
      "code" in data &&
      "message" in data &&
      typeof data.code === "string" &&
      typeof data.message === "string"
    ) {
      const apiMessage = data as MessageResponse;
      return {
        ...response,
        data: {
          ...apiMessage,
          message: resolveApiMessage(
            locale,
            "messages",
            apiMessage,
            apiMessage.message,
          ),
        } as T,
      };
    }

    return response;
  }

  return {
    ...response,
    message: resolveApiMessage(
      locale,
      response.error ? "errors" : "messages",
      response,
      response.message ?? notificationText(locale, "requestFailed"),
    ),
  };
}

type StoreSet = Parameters<StateCreator<State & Actions>>[0];
type StoreGet = Parameters<StateCreator<State & Actions>>[1];

const MAX_AUTO_SESSION_RETRIES = 3;
let sessionCheckSequence = 0;
let sessionRetryTimer: number | null = null;
let sessionRetryAttempts = 0;

function clearSessionRetry() {
  if (sessionRetryTimer !== null) {
    window.clearTimeout(sessionRetryTimer);
    sessionRetryTimer = null;
  }
}

function scheduleSessionRetry(
  set: StoreSet,
  get: StoreGet,
  returnPath: string,
  delaySeconds: number,
) {
  clearSessionRetry();
  if (sessionRetryAttempts >= MAX_AUTO_SESSION_RETRIES) return;
  sessionRetryAttempts += 1;
  sessionRetryTimer = window.setTimeout(() => {
    sessionRetryTimer = null;
    void checkAdminSession(set, get, returnPath, {
      shellOpen: get().adminSessionStatus === "ready" && get().adminMe !== null,
      background: true,
    });
  }, delaySeconds * 1000);
}

async function redirectToLogin(
  set: StoreSet,
  returnPath: string,
  language: string,
): Promise<AdminSessionResult> {
  clearSessionRetry();
  sessionRetryAttempts = 0;
  clearTokens();
  set({
    adminError: null,
    adminErrorTemporary: false,
    adminReturnPath: returnPath,
    adminSessionStatus: "redirecting",
    adminMe: null,
    adminStatus: null,
    adminSessionWarning: false,
  });
  try {
    await redirectToHostedLogin(returnPath);
    return { status: "redirecting" };
  } catch (error: unknown) {
    const message = errorMessage(
      error,
      notificationText(language, "unableToStartAdminAuth"),
    );
    set({
      adminError: message,
      adminErrorTemporary: false,
      adminSessionStatus: "error",
    });
    return { status: "error", message };
  }
}

function reloadFailedLists(get: StoreGet) {
  const state = get();
  if (state.adminOverview.isError()) void state.getAdminOverview();
  if (state.adminSessions.isError()) {
    void state.getAdminSessions(state.adminSessionsQuery);
  }
  if (state.adminKeys.isError()) {
    void state.getAdminKeys(state.adminKeysQuery);
  }
  if (state.apiKeys.isError()) {
    void state.getApiKeys(state.apiKeysQuery);
  }
  if (state.oauthClients.isError()) {
    void state.getOAuthClients(state.oauthClientsQuery);
  }
  if (state.organizations.isError()) {
    void state.getOrganizations(state.organizationsQuery);
  }
  if (state.serviceAccounts.isError()) {
    void state.getServiceAccounts(state.serviceAccountsQuery);
  }
  if (state.users.isError()) {
    void state.getUsers(state.usersQuery);
  }
  if (state.userInvitations.isError()) {
    void state.getUserInvitations(state.userInvitationsQuery);
  }
  if (state.superAdminUsers.isError()) {
    void state.getSuperAdminUsers();
  }
  if (state.outboxEvents.isError()) {
    void state.getOutboxEvents(state.outboxEventsQuery);
  }
  if (state.userOrganizations.isError() && state.userOrganizations.meta) {
    void state.getUserOrganizations(state.userOrganizations.meta);
  }
  if (state.configuration.isError() && !state.configuration.data) {
    void state.getConfigurations();
  }
  if (state.accessControlRules.isError() && !state.accessControlRules.data) {
    void state.getAccessControlRules();
  }
}

async function checkAdminSession(
  set: StoreSet,
  get: StoreGet,
  returnPath: string,
  options: { shellOpen: boolean; background: boolean },
): Promise<AdminSessionResult> {
  const sequence = ++sessionCheckSequence;
  clearSessionRetry();
  const language = get().language;

  if (!options.background) {
    set({
      adminError: null,
      adminErrorTemporary: false,
      adminReturnPath: returnPath,
      adminSessionStatus: "checking",
      adminSessionWarning: false,
    });
  } else {
    set({ adminReturnPath: returnPath });
  }

  const accessToken = getAccessToken();
  const tokens = getStoredTokens();

  // Without a usable access token the refresh token resumes the session;
  // Http asks the token manager for a new one before its first call. Only
  // when neither exists is the browser sent to sign in again.
  if (!tokenIsValid(accessToken) && !tokens?.refresh_token) {
    if (sequence !== sessionCheckSequence) return { status: "ready" };
    return redirectToLogin(set, returnPath, language);
  }

  let response: ApiResponse<AdminMe>;
  try {
    response = await localizedApiResponse(
      language,
      services.admin.getAdminMe(),
    );
  } catch (error: unknown) {
    response = {
      error: true,
      data: null,
      message: errorMessage(
        error,
        notificationText(language, "adminSessionCheckFailed"),
      ),
    };
  }

  if (sequence !== sessionCheckSequence) return { status: "ready" };

  const { data, error, message, status, retryAfter } = response;
  if (error || !data) {
    if (status === 401) {
      return redirectToLogin(set, returnPath, language);
    }

    if (isAdminApiTransientFailure({ status })) {
      const retryDelay = retryAfter ?? DEFAULT_RETRY_AFTER_SECONDS;
      if (options.shellOpen) {
        set({
          adminError: null,
          adminErrorTemporary: false,
          adminReturnPath: returnPath,
          adminSessionStatus: "ready",
          adminSessionWarning: true,
        });
        scheduleSessionRetry(set, get, returnPath, retryDelay);
        return { status: "ready" };
      }

      const errorText = notificationText(language, "adminSessionUnavailable");
      set({
        adminError: errorText,
        adminErrorTemporary: true,
        adminReturnPath: returnPath,
        adminSessionStatus: "error",
        adminMe: null,
        adminStatus: null,
        adminSessionWarning: false,
      });
      scheduleSessionRetry(set, get, returnPath, retryDelay);
      return { status: "error", message: errorText };
    }

    const failureMessage =
      message ?? notificationText(language, "adminSessionCheckFailed");
    set({
      adminError: failureMessage,
      adminErrorTemporary: false,
      adminReturnPath: returnPath,
      adminSessionStatus: "error",
      adminMe: null,
      adminStatus: null,
      adminSessionWarning: false,
    });
    return { status: "error", message: failureMessage };
  }

  const recoveredWarning = get().adminSessionWarning;
  sessionRetryAttempts = 0;
  clearSessionRetry();
  set({
    adminError: null,
    adminErrorTemporary: false,
    adminReturnPath: returnPath,
    adminSessionStatus: "ready",
    adminMe: data,
    adminSessionWarning: false,
  });
  if (recoveredWarning) reloadFailedLists(get);
  return { status: "ready" };
}

const store: StateCreator<State & Actions> = (set, get) => ({
  ...initialState,

  clearAdminError: () => set({ adminError: null }),

  completeOAuthCallback: async (
    params: OAuthCallbackParams,
  ): Promise<OAuthCallbackResult> => {
    const request = getOAuthRequest();

    if (!request || !params.state || request.state !== params.state) {
      clearTokens();
      clearOAuthRequest();
      return {
        status: "error",
        message: notificationText(get().language, "invalidOAuthState"),
      };
    }

    if (params.error) {
      if (params.error === "login_required") {
        try {
          await redirectToHostedLogin(request.returnPath);
          return { status: "redirecting" };
        } catch (error: unknown) {
          return {
            status: "error",
            message: errorMessage(
              error,
              notificationText(get().language, "unableToRestartSignIn"),
            ),
          };
        }
      }

      clearOAuthRequest();
      return {
        status: "error",
        message:
          params.errorDescription ??
          notificationText(get().language, "oauthAuthorizationFailed", {
            error: params.error,
          }),
      };
    }

    if (!params.code) {
      return {
        status: "error",
        message: notificationText(
          get().language,
          "missingOAuthAuthorizationCode",
        ),
      };
    }

    try {
      const tokens = await exchangeAuthorizationCode(
        params.code,
        request.codeVerifier,
      );
      storeTokens(tokens);
      clearOAuthRequest();
      return {
        status: "success",
        returnPath: request.returnPath || "/",
      };
    } catch (error: unknown) {
      clearTokens();
      return {
        status: "error",
        message: errorMessage(
          error,
          notificationText(get().language, "oauthCallbackFailed"),
        ),
      };
    }
  },

  ensureAdminSession: async (returnPath) => {
    sessionRetryAttempts = 0;
    const shellOpen =
      get().adminSessionStatus === "ready" && get().adminMe !== null;
    return checkAdminSession(set, get, returnPath, {
      shellOpen,
      background: shellOpen,
    });
  },

  retryAdminSession: async () => {
    sessionRetryAttempts = 0;
    const { adminReturnPath, adminSessionStatus, adminMe } = get();
    return checkAdminSession(set, get, adminReturnPath, {
      shellOpen: adminSessionStatus === "ready" && adminMe !== null,
      background: true,
    });
  },

  logout: async (returnPath) => {
    sessionCheckSequence += 1;
    sessionRetryAttempts = 0;
    clearSessionRetry();
    set({
      adminError: null,
      adminErrorTemporary: false,
      adminReturnPath: returnPath,
      adminSessionStatus: "redirecting",
      adminMe: null,
      adminStatus: null,
      adminSessionWarning: false,
    });
    try {
      await logoutAndRedirect(returnPath);
    } catch (error: unknown) {
      const message = errorMessage(
        error,
        notificationText(get().language, "unableToRestartAdminAuth"),
      );
      set({
        adminError: message,
        adminErrorTemporary: false,
        adminReturnPath: returnPath,
        adminSessionStatus: "error",
        adminMe: null,
        adminStatus: null,
      });
    }
  },

  signIn: async (returnPath) => {
    sessionCheckSequence += 1;
    sessionRetryAttempts = 0;
    clearSessionRetry();
    set({
      adminError: null,
      adminErrorTemporary: false,
      adminReturnPath: returnPath,
      adminSessionStatus: "redirecting",
      adminMe: null,
      adminStatus: null,
      adminSessionWarning: false,
    });
    try {
      await redirectToHostedLogin(returnPath);
      return { status: "redirecting" };
    } catch (error: unknown) {
      const message = errorMessage(
        error,
        notificationText(get().language, "unableToStartAdminAuth"),
      );
      set({
        adminError: message,
        adminErrorTemporary: false,
        adminReturnPath: returnPath,
        adminSessionStatus: "error",
        adminMe: null,
        adminStatus: null,
      });
      return { status: "error", message };
    }
  },

  getAdminHealth: async () => {
    const adminHealth = get().adminHealth;
    set({ adminHealth: adminHealth.setLoading() });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getAdminHealth(),
    );
    if (error || !data) {
      set({ adminHealth: adminHealth.setError(message) });
      return;
    }

    set({
      adminHealth: adminHealth.setSuccess(data),
      adminStatus: mapAdminHealth(data),
    });
    if (get().adminSessionWarning) {
      void checkAdminSession(set, get, get().adminReturnPath, {
        shellOpen:
          get().adminSessionStatus === "ready" && get().adminMe !== null,
        background: true,
      });
    }
  },

  getAdminOverview: async () => {
    const adminOverview = get().adminOverview;
    set({ adminOverview: adminOverview.setLoading() });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getAdminOverview(),
    );
    if (error) {
      set({ adminOverview: adminOverview.setError(message) });
      return;
    }
    set({ adminOverview: adminOverview.setSuccess(data) });
  },

  getAdminSessions: async (query?: ListAdminSessionsQuery) => {
    const adminSessions = get().adminSessions;
    set({
      adminSessions: adminSessions.setLoading(),
      adminSessionsQuery: query ?? {},
    });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getAdminSessions(query),
    );
    if (error) {
      set({ adminSessions: adminSessions.setError(message) });
      return;
    }
    set({ adminSessions: adminSessions.setSuccess(data) });
  },

  revokeAdminSession: async (sessionId) => {
    const adminSessions = get().adminSessions;
    set({ adminSessions: adminSessions.setLoading() });

    const { error, message } = await localizedApiResponse(
      get().language,
      services.admin.revokeAdminSession(sessionId),
    );
    if (error) {
      set({ adminSessions: adminSessions.setError(message) });
      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "sessionRevokeFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "sessionRevoked"),
    );
    if (get().adminMe?.authentication.sessionId === sessionId) {
      await get().logout("/sessions");
      return true;
    }

    await Promise.all([
      get().getAdminSessions(get().adminSessionsQuery),
      get().getAdminOverview(),
    ]);
    return true;
  },

  revokeUserSessions: async (userId) => {
    const adminSessions = get().adminSessions;
    set({ adminSessions: adminSessions.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.revokeUserSessions(userId),
    );
    if (error) {
      set({ adminSessions: adminSessions.setError(message) });
      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "userSessionsRevokeFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "userSessionsRevoked", {
        count: data?.revokedSessions ?? 0,
      }),
    );
    if (get().adminMe?.user?.id === userId) {
      await get().logout("/sessions");
      return true;
    }

    await Promise.all([
      get().getAdminSessions(get().adminSessionsQuery),
      get().getAdminOverview(),
    ]);
    return true;
  },

  setLanguage: (lang: "en" | "it") => {
    set({ language: lang });
    Settings.set("language", lang);
    void services.admin.updateProfile(lang).catch(() => {
      // Saving the preference must not interrupt the local language change.
    });
  },

  loadApiMessages: async (locale) => {
    const response = await services.admin.getApiMessages(
      locale ?? get().language,
    );
    if (!response.error && response.data) {
      registerApiMessageCatalog(response.data);
    }
  },

  getAdminKeys: async (query?: Query) => {
    const adminKeysQuery = { ...(query ?? get().adminKeysQuery) };
    const adminKeys = get().adminKeys;
    set({ adminKeys: adminKeys.setLoading(), adminKeysQuery });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getAdminKeys(adminKeysQuery),
    );
    if (get().adminKeysQuery !== adminKeysQuery) return;
    if (error) {
      set({ adminKeys: adminKeys.setError(message) });
      return;
    }
    set({ adminKeys: adminKeys.setSuccess(data) });
  },

  createAdminKey: async (
    adminKey: CreateAdminKeyRequest,
  ): Promise<CreateAdminKeyResponse | null> => {
    const adminKeys = get().adminKeys;
    set({ adminKeys: adminKeys.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.createAdminKey(adminKey),
    );

    if (error) {
      set({ adminKeys: adminKeys.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "adminKeyCreateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "adminKeyCreated"),
    );
    get().getAdminKeys();
    return data;
  },

  updateAdminKey: async (id: string, adminKey: UpdateAdminKeyRequest) => {
    const adminKeys = get().adminKeys;
    set({ adminKeys: adminKeys.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.updateAdminKey(id, adminKey),
    );

    if (error) {
      set({ adminKeys: adminKeys.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "adminKeyUpdateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "adminKeyUpdated"),
    );

    get().getAdminKeys();
    return data;
  },

  revokeAdminKey: async (id: string) => {
    const adminKeys = get().adminKeys;
    set({ adminKeys: adminKeys.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.revokeAdminKey(id),
    );

    if (error) {
      set({ adminKeys: adminKeys.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "adminKeyRevokeFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      data?.message ??
        message ??
        notificationText(get().language, "adminKeyRevoked"),
    );

    get().getAdminKeys();
    return true;
  },

  getApiKeys: async (query?: ApiKeyQuery) => {
    const apiKeysQuery = { ...(query ?? get().apiKeysQuery) };
    const apiKeys = get().apiKeys;
    set({ apiKeys: apiKeys.setLoading(), apiKeysQuery });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getApiKeys(apiKeysQuery),
    );
    if (get().apiKeysQuery !== apiKeysQuery) return;
    if (error) {
      set({ apiKeys: apiKeys.setError(message) });
      return;
    }
    set({ apiKeys: apiKeys.setSuccess(data) });
  },

  createApiKey: async (
    apiKey: CreateApiKeyRequest,
  ): Promise<CreateApiKeyResponse | null> => {
    const apiKeys = get().apiKeys;
    set({ apiKeys: apiKeys.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.createApiKey(apiKey),
    );

    if (error) {
      set({ apiKeys: apiKeys.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "apiKeyCreateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "apiKeyCreated"),
    );
    get().getApiKeys();
    return data;
  },

  updateApiKeyAttrs: async (id: string, attrs: JsonValue) => {
    const apiKeys = get().apiKeys;
    set({ apiKeys: apiKeys.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.updateApiKeyAttrs(id, { attrs }),
    );

    if (error) {
      set({ apiKeys: apiKeys.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "apiKeyAttrsUpdateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "apiKeyAttrsUpdated"),
    );

    get().getApiKeys();
    return data;
  },

  revokeApiKey: async (id: string) => {
    const apiKeys = get().apiKeys;
    set({ apiKeys: apiKeys.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.revokeApiKey(id),
    );

    if (error) {
      set({ apiKeys: apiKeys.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "apiKeyRevokeFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      data?.message ??
        message ??
        notificationText(get().language, "apiKeyRevoked"),
    );

    get().getApiKeys();
    return true;
  },

  deleteApiKey: async (id: string) => {
    const apiKeys = get().apiKeys;
    set({ apiKeys: apiKeys.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.deleteApiKey(id),
    );

    if (error) {
      set({ apiKeys: apiKeys.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "apiKeyDeleteFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      data?.message ??
        message ??
        notificationText(get().language, "apiKeyDeleted"),
    );

    get().getApiKeys();
    return true;
  },

  resolveActorEmail: (actorId?: string | null) => {
    if (!actorId) return undefined;
    const current = get().adminMe?.user;
    if (current?.id === actorId) return current.email;
    return get().users.data?.data.find((user) => user.id === actorId)?.email;
  },

  getConfigurations: async () => {
    const configuration = get().configuration;
    set({ configuration: configuration.setLoading() });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getConfigurations(),
    );
    if (error) {
      set({ configuration: configuration.setError(message) });
      return;
    }
    set({
      configuration: configuration.setSuccess(data),
      configurationConflict: null,
    });
  },

  updateConfigurations: async (config: Configuration, revision?: string) => {
    const item = get().configuration;
    const document = item.data;
    if (!document) return false;
    set({ configuration: item.setLoading() });

    const { data, error, message, status } = await localizedApiResponse(
      get().language,
      services.admin.updateConfigurations({
        revision: revision ?? document.revision,
        config,
      }),
    );
    if (error || !data) {
      if (status === 409) {
        set({ configuration: item.setSuccess(document) });
        await get().refreshConfigurationConflict();
        return false;
      }
      set({ configuration: item.setError(message) });
      showStoreNotification(
        get().language,
        "error",
        message ??
          notificationText(get().language, "gatewayConfigurationUpdateFailed"),
      );
      return false;
    }

    const { activation, durableQuotaWarning, ...savedDocument } = data;
    set({
      configuration: item.setSuccess(savedDocument),
      configurationConflict: null,
    });
    showStoreNotification(
      get().language,
      activation === "restart_required" ? "warning" : "success",
      notificationText(
        get().language,
        durableQuotaWarning
          ? "gatewayConfigurationDurableQuotaWarning"
          : activation === "restart_required"
            ? "gatewayConfigurationRestartRequired"
            : "gatewayConfigurationUpdated",
        { quotas: durableQuotaWarning?.quotas.join(", ") ?? "" },
      ),
      durableQuotaWarning ? false : undefined,
    );
    return true;
  },

  refreshConfigurationConflict: async () => {
    const latest = new StoreItem<ConfigurationDocument>();
    set({ configurationConflict: latest.setLoading() });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getConfigurations(),
    );
    set({
      configurationConflict:
        error || !data ? latest.setError(message) : latest.setSuccess(data),
    });
  },

  reloadConfigurationConflict: () => {
    const latest = get().configurationConflict?.data;
    if (latest)
      set({
        configuration: get().configuration.setSuccess(latest),
        configurationConflict: null,
      });
  },

  overwriteConfigurations: async (config: Configuration) => {
    const latest = get().configurationConflict?.data;
    if (!latest) return false;
    return get().updateConfigurations(config, latest.revision);
  },

  refreshAccessControlRulesConflict: async () => {
    const latest = new StoreItem<AccessControlRulesResponse>();
    set({ accessControlRulesConflict: latest.setLoading() });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getAccessControlRules(),
    );
    set({
      accessControlRulesConflict:
        error || !data ? latest.setError(message) : latest.setSuccess(data),
    });
  },

  reloadAccessControlRulesConflict: () => {
    const latest = get().accessControlRulesConflict?.data;
    if (!latest) return null;
    set({
      accessControlRules: get().accessControlRules.setSuccess(latest),
      accessControlRulesConflict: null,
      accessControlValidation: get().accessControlValidation.setSuccess(
        accessControlValidationFromRules(latest),
      ),
    });
    return latest;
  },

  overwriteAccessControlRules: async (content: string) => {
    const latest = get().accessControlRulesConflict?.data;
    if (!latest) return null;
    return get().updateAccessControlRules({
      content,
      revision: latest.revision,
    });
  },

  getAccessControlRules: async () => {
    const accessControlRules = get().accessControlRules;
    set({ accessControlRules: accessControlRules.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getAccessControlRules(),
    );
    if (error) {
      set({ accessControlRules: accessControlRules.setError(message) });
      return;
    }

    set({
      accessControlRules: accessControlRules.setSuccess(data),
      accessControlRulesConflict: null,
      accessControlValidation: get().accessControlValidation.setSuccess(
        data ? accessControlValidationFromRules(data) : null,
      ),
    });
  },

  updateAccessControlRules: async (
    request: UpdateAccessControlRulesRequest,
  ) => {
    const accessControlRules = get().accessControlRules;
    set({ accessControlRules: accessControlRules.setLoading() });

    const { data, error, message, status } = await localizedApiResponse(
      get().language,
      services.admin.updateAccessControlRules(request),
    );

    if (error || !data) {
      if (status === 409) {
        set({
          accessControlRules: accessControlRules.setSuccess(
            accessControlRules.data ?? null,
          ),
        });
        await get().refreshAccessControlRulesConflict();
        return null;
      }
      set({ accessControlRules: accessControlRules.setError(message) });
      showStoreNotification(
        get().language,
        "error",
        message ?? translate(get().language, "failedToSaveAccessControlRules"),
      );
      return null;
    }

    set({
      accessControlRules: accessControlRules.setSuccess(data),
      accessControlRulesConflict: null,
      accessControlValidation: get().accessControlValidation.setSuccess(
        data ? accessControlValidationFromRules(data) : null,
      ),
    });

    showStoreNotification(
      get().language,
      "success",
      translate(get().language, "rulesSaved"),
    );

    return data;
  },

  validateAccessControlRules: async (
    request: ValidateAccessControlRulesRequest,
  ) => {
    const accessControlValidation = get().accessControlValidation;
    set({
      accessControlValidation: accessControlValidation.setLoading(),
    });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.validateAccessControlRules(request),
    );

    if (error) {
      set({
        accessControlValidation: accessControlValidation.setError(message),
      });
      return null;
    }

    set({
      accessControlValidation: accessControlValidation.setSuccess(data),
    });
    return data;
  },

  evaluateAccessControlRules: async (request: EvaluateAccessControlRequest) => {
    const accessControlEvaluation = get().accessControlEvaluation;
    set({
      accessControlEvaluation: accessControlEvaluation.setLoading(),
    });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.evaluateAccessControlRules(request),
    );

    if (error) {
      set({
        accessControlEvaluation: accessControlEvaluation.setError(message),
      });
      return null;
    }

    set({
      accessControlEvaluation: accessControlEvaluation.setSuccess(data),
    });
    return data;
  },

  evaluateAccessControlCapabilities: async (
    request: EvaluateAccessControlCapabilitiesRequest,
  ) => {
    const evaluation = get().accessControlCapabilitiesEvaluation;
    set({
      accessControlCapabilitiesEvaluation: evaluation.setLoading(),
    });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.evaluateAccessControlCapabilities(request),
    );

    if (error) {
      set({
        accessControlCapabilitiesEvaluation: evaluation.setError(message),
      });
      return null;
    }

    set({
      accessControlCapabilitiesEvaluation: evaluation.setSuccess(data),
    });
    return data;
  },

  getOAuthClients: async (query?: SearchQuery) => {
    const oauthClientsQuery = { ...(query ?? get().oauthClientsQuery) };
    const oauthClients = get().oauthClients;
    set({ oauthClients: oauthClients.setLoading(), oauthClientsQuery });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getOAuthClients(oauthClientsQuery),
    );
    if (get().oauthClientsQuery !== oauthClientsQuery) return;
    if (error) {
      set({ oauthClients: oauthClients.setError(message) });
      return;
    }
    set({ oauthClients: oauthClients.setSuccess(data) });
  },

  createOAuthClient: async (
    oauthClient: CreateOAuthClientRequest,
  ): Promise<CreateOAuthClientResponse | null> => {
    const oauthClients = get().oauthClients;
    set({ oauthClients: oauthClients.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.createOAuthClient(oauthClient),
    );

    if (error) {
      set({ oauthClients: oauthClients.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "oauthClientCreateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "oauthClientCreated"),
    );
    get().getOAuthClients();
    return data;
  },

  updateOAuthClient: async (
    clientId: string,
    oauthClient: UpdateOAuthClientRequest,
  ) => {
    const oauthClients = get().oauthClients;
    set({ oauthClients: oauthClients.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.updateOAuthClient(clientId, oauthClient),
    );

    if (error) {
      set({ oauthClients: oauthClients.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "oauthClientUpdateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "oauthClientUpdated"),
    );

    get().getOAuthClients();
    return data;
  },

  enableOAuthClient: async (clientId: string) => {
    const oauthClients = get().oauthClients;
    set({ oauthClients: oauthClients.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.enableOAuthClient(clientId),
    );

    if (error) {
      set({ oauthClients: oauthClients.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "oauthClientEnableFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "oauthClientEnabled"),
    );

    get().getOAuthClients();
    return data;
  },

  disableOAuthClient: async (clientId: string) => {
    const oauthClients = get().oauthClients;
    set({ oauthClients: oauthClients.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.disableOAuthClient(clientId),
    );

    if (error) {
      set({ oauthClients: oauthClients.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "oauthClientDisableFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "oauthClientDisabled"),
    );

    get().getOAuthClients();
    return data;
  },

  deleteOAuthClient: async (clientId: string) => {
    const oauthClients = get().oauthClients;
    set({ oauthClients: oauthClients.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.deleteOAuthClient(clientId),
    );

    if (error) {
      set({ oauthClients: oauthClients.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "oauthClientDeleteFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      data?.message ??
        message ??
        notificationText(get().language, "oauthClientDeleted"),
    );

    get().getOAuthClients();
    return true;
  },

  rotateOAuthClientSecret: async (
    clientId: string,
  ): Promise<RotateOAuthClientSecretResponse | null> => {
    const oauthClients = get().oauthClients;
    set({ oauthClients: oauthClients.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.rotateOAuthClientSecret(clientId),
    );

    if (error) {
      set({ oauthClients: oauthClients.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ??
          notificationText(get().language, "oauthClientSecretRotateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "oauthClientSecretRotated"),
    );

    get().getOAuthClients();
    return data;
  },

  getOrganizations: async (query?: SearchQuery) => {
    const organizationsQuery = { ...(query ?? get().organizationsQuery) };
    const organizations = get().organizations;
    set({ organizations: organizations.setLoading(), organizationsQuery });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getOrganizations(organizationsQuery),
    );
    if (get().organizationsQuery !== organizationsQuery) return;
    if (error) {
      set({ organizations: organizations.setError(message) });
      return;
    }
    set({ organizations: organizations.setSuccess(data) });
  },

  searchOrganizationOptions: async (
    query: string,
    excludedIds: string[] = [],
  ): Promise<SelectOption[]> => {
    const { data, error } = await localizedApiResponse(
      get().language,
      services.admin.getOrganizations({
        q: query || undefined,
        limit: 20,
      }),
    );
    if (error) return [];

    const excluded = new Set(excludedIds);
    return (data?.data ?? [])
      .filter((organization) => !excluded.has(organization.id))
      .map((organization) => ({
        value: organization.id,
        label: organization.name,
      }));
  },

  createOrganization: async (organization: CreateOrganizationRequest) => {
    const organizations = get().organizations;
    set({ organizations: organizations.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.createOrganization(organization),
    );

    if (error) {
      set({ organizations: organizations.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "organizationCreateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "organizationCreated"),
    );
    get().getOrganizations();
    return data ?? null;
  },

  updateOrganization: async (
    id: string,
    organization: UpdateOrganizationRequest,
  ) => {
    const organizations = get().organizations;
    set({ organizations: organizations.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.updateOrganization(id, organization),
    );

    if (error) {
      set({ organizations: organizations.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "organizationUpdateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "organizationUpdated"),
    );

    get().getOrganizations();
    return data ?? null;
  },

  deleteOrganization: async (id: string) => {
    const organizations = get().organizations;
    set({ organizations: organizations.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.deleteOrganization(id),
    );

    if (error) {
      set({ organizations: organizations.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "organizationDeleteFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      data?.message ??
        message ??
        notificationText(get().language, "organizationDeleted"),
    );

    get().getOrganizations();
    return true;
  },

  getServiceAccounts: async (query?: SearchQuery) => {
    const serviceAccountsQuery = { ...(query ?? get().serviceAccountsQuery) };
    const serviceAccounts = get().serviceAccounts;
    set({
      serviceAccounts: serviceAccounts.setLoading(),
      serviceAccountsQuery,
    });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getServiceAccounts(serviceAccountsQuery),
    );
    if (get().serviceAccountsQuery !== serviceAccountsQuery) return;
    if (error) {
      set({ serviceAccounts: serviceAccounts.setError(message) });
      return;
    }
    set({ serviceAccounts: serviceAccounts.setSuccess(data) });
  },

  searchServiceAccountOptions: async (
    query: string,
  ): Promise<SelectOption[]> => {
    const { data, error } = await localizedApiResponse(
      get().language,
      services.admin.getServiceAccounts({
        q: query || undefined,
        limit: 20,
      }),
    );
    if (error) return [];

    return (data?.data ?? []).map((serviceAccount) => ({
      value: serviceAccount.id,
      label: `${serviceAccount.name} (${serviceAccount.id})`,
    }));
  },

  createServiceAccount: async (serviceAccount: CreateServiceAccountRequest) => {
    const serviceAccounts = get().serviceAccounts;
    set({ serviceAccounts: serviceAccounts.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.createServiceAccount(serviceAccount),
    );

    if (error) {
      set({ serviceAccounts: serviceAccounts.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ??
          notificationText(get().language, "serviceAccountCreateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "serviceAccountCreated"),
    );
    get().getServiceAccounts();
    return data;
  },

  updateServiceAccount: async (
    id: string,
    serviceAccount: UpdateServiceAccountRequest,
  ) => {
    const serviceAccounts = get().serviceAccounts;
    set({ serviceAccounts: serviceAccounts.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.updateServiceAccount(id, serviceAccount),
    );

    if (error) {
      set({ serviceAccounts: serviceAccounts.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ??
          notificationText(get().language, "serviceAccountUpdateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "serviceAccountUpdated"),
    );

    get().getServiceAccounts();
    return data;
  },

  deleteServiceAccount: async (id: string) => {
    const serviceAccounts = get().serviceAccounts;
    set({ serviceAccounts: serviceAccounts.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.deleteServiceAccount(id),
    );

    if (error) {
      set({ serviceAccounts: serviceAccounts.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ??
          notificationText(get().language, "serviceAccountDeleteFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      data?.message ??
        message ??
        notificationText(get().language, "serviceAccountDeleted"),
    );

    get().getServiceAccounts();
    return true;
  },

  getUsers: async (query?: UsersQuery) => {
    const usersQuery = { ...(query ?? get().usersQuery) };
    const users = get().users;
    set({ users: users.setLoading(), usersQuery });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getUsers(usersQuery),
    );
    if (get().usersQuery !== usersQuery) return;
    if (error) {
      set({ users: users.setError(message) });
      return;
    }
    set({ users: users.setSuccess(data) });
  },

  searchUserOptions: async (query: string): Promise<SelectOption[]> => {
    const { data, error } = await localizedApiResponse(
      get().language,
      services.admin.getUsers({
        q: query || undefined,
        limit: 20,
      }),
    );
    if (error) return [];

    return (data?.data ?? []).map((user) => ({
      value: user.id,
      label: `${user.email} (${user.nickname})`,
    }));
  },

  getSuperAdminUsers: async () => {
    const superAdminUsers = get().superAdminUsers;
    set({ superAdminUsers: superAdminUsers.setLoading() });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getSuperAdminUsers(),
    );
    if (error) {
      set({ superAdminUsers: superAdminUsers.setError(message) });
      return;
    }
    set({ superAdminUsers: superAdminUsers.setSuccess(data) });
  },

  createUser: async (user: CreateUserRequest) => {
    const users = get().users;
    set({ users: users.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.createUser(user),
    );

    if (error) {
      set({ users: users.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "userCreateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "userCreated"),
    );
    get().getUsers(get().usersQuery);
    return data ?? null;
  },

  inviteUser: async (user: CreateUserInvitationRequest) => {
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.inviteUser(user),
    );

    if (error) {
      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "userInvitationSendFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      data?.message ??
        message ??
        notificationText(get().language, "userInvitationSent"),
    );
    get().getUserInvitations(get().userInvitationsQuery);
    return true;
  },

  getUserInvitations: async (query?: SearchQuery) => {
    const invitationsQuery = { ...(query ?? get().userInvitationsQuery) };
    const userInvitations = get().userInvitations;
    set({
      userInvitations: userInvitations.setLoading(),
      userInvitationsQuery: invitationsQuery,
    });
    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getUserInvitations(invitationsQuery),
    );
    if (get().userInvitationsQuery !== invitationsQuery) return;
    if (error) {
      set({ userInvitations: userInvitations.setError(message) });
      return;
    }
    set({ userInvitations: userInvitations.setSuccess(data) });
  },

  resendUserInvitation: async (id: string) => {
    const userInvitations = get().userInvitations;
    set({ userInvitations: userInvitations.setLoading() });

    const { error, message } = await localizedApiResponse(
      get().language,
      services.admin.resendUserInvitation(id),
    );

    if (error) {
      set({ userInvitations: userInvitations.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ??
          notificationText(get().language, "userInvitationResendFailed"),
      );
      return;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "userInvitationResent"),
    );
    get().getUserInvitations(get().userInvitationsQuery);
  },

  revokeUserInvitation: async (id: string) => {
    const userInvitations = get().userInvitations;
    set({ userInvitations: userInvitations.setLoading() });

    const { error, message } = await localizedApiResponse(
      get().language,
      services.admin.revokeUserInvitation(id),
    );

    if (error) {
      set({ userInvitations: userInvitations.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ??
          notificationText(get().language, "userInvitationRevokeFailed"),
      );
      return;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "userInvitationRevoked"),
    );
    get().getUserInvitations(get().userInvitationsQuery);
  },

  updateUser: async (id: string, user: UpdateUserRequest) => {
    const users = get().users;
    set({ users: users.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.updateUser(id, user),
    );

    if (error) {
      set({ users: users.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "userUpdateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "userUpdated"),
    );

    get().getUsers(get().usersQuery);
    return data ?? null;
  },

  deleteUser: async (id: string) => {
    const users = get().users;
    set({ users: users.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.deleteUser(id),
    );

    if (error) {
      set({ users: users.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "userDeleteFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      data?.message ??
        message ??
        notificationText(get().language, "userDeleted"),
    );

    get().getUsers(get().usersQuery);
    return true;
  },

  updateUserAttrs: async (id: string, attrs: JsonValue) => {
    const users = get().users;
    set({ users: users.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.updateUserAttrs(id, { attrs }),
    );

    if (error) {
      set({ users: users.setError(message) });

      showStoreNotification(
        get().language,
        "error",
        message ?? notificationText(get().language, "userAttrsUpdateFailed"),
      );
      return null;
    }

    showStoreNotification(
      get().language,
      "success",
      notificationText(get().language, "userAttrsUpdated"),
    );

    get().getUsers(get().usersQuery);
    return data ?? null;
  },

  getUserOrganizations: async (id: string) => {
    const userOrganizations = get().userOrganizations;
    if (userOrganizations.meta !== id) {
      userOrganizations.setData(null);
    }
    set({
      userOrganizations: userOrganizations.setMeta(id).setLoading(),
    });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getUserOrganizations(id),
    );
    if (get().userOrganizations.meta !== id) return;

    if (error) {
      set({
        userOrganizations: userOrganizations.setError(message),
      });
      showStoreNotification(
        get().language,
        "error",
        message ??
          notificationText(get().language, "userOrganizationsLoadFailed"),
      );
      return;
    }

    set({
      userOrganizations: userOrganizations.setSuccess(data ?? [], id),
    });
  },

  getUserOrganizationOptions: async (id: string): Promise<SelectOption[]> => {
    const { data, error } = await localizedApiResponse(
      get().language,
      services.admin.getUserOrganizations(id),
    );
    if (error) return [];

    return (data ?? []).map((organization) => ({
      value: organization.id,
      label: organization.name,
    }));
  },

  upsertUserOrganization: async (id, orgId, role) => {
    const userOrganizations = get().userOrganizations;
    set({
      userOrganizations: userOrganizations.setMeta(id).setLoading(),
    });

    const { error, message } = await localizedApiResponse(
      get().language,
      services.admin.addUserToOrganization(id, orgId, { role }),
    );
    if (error) {
      if (get().userOrganizations.meta === id) {
        set({
          userOrganizations: userOrganizations.setError(message),
        });
      }
      showStoreNotification(
        get().language,
        "error",
        message ??
          notificationText(get().language, "userOrganizationUpdateFailed"),
      );
      return false;
    }

    if (get().userOrganizations.meta === id) {
      await get().getUserOrganizations(id);
    }
    return true;
  },

  removeUserOrganization: async (id, orgId) => {
    const userOrganizations = get().userOrganizations;
    set({
      userOrganizations: userOrganizations.setMeta(id).setLoading(),
    });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.removeUserFromOrganization(id, orgId),
    );
    if (error) {
      if (get().userOrganizations.meta === id) {
        set({
          userOrganizations: userOrganizations.setError(message),
        });
      }
      showStoreNotification(
        get().language,
        "error",
        message ??
          notificationText(get().language, "userOrganizationRemoveFailed"),
      );
      return false;
    }

    showStoreNotification(
      get().language,
      "success",
      data?.message ??
        message ??
        notificationText(get().language, "userOrganizationRemoved"),
    );
    if (get().userOrganizations.meta === id) {
      await get().getUserOrganizations(id);
    }
    return true;
  },

  getOutboxEvents: async (query) => {
    const outboxEvents = get().outboxEvents;
    set({
      outboxEvents: outboxEvents.setLoading(),
      outboxEventsQuery: query ?? {},
    });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getOutboxEvents(query),
    );
    if (error) {
      set({
        outboxEvents: outboxEvents.setError(message),
      });
      return;
    }

    set({ outboxEvents: outboxEvents.setSuccess(data) });
  },

  getOutboxEvent: async (eventId) => {
    const selected = get().selectedOutboxEvent;
    set({ selectedOutboxEvent: selected.setLoading() });

    const { data, error, message } = await localizedApiResponse(
      get().language,
      services.admin.getOutboxEvent(eventId),
    );
    if (error) {
      set({
        selectedOutboxEvent: selected.setError(message),
      });
      return;
    }

    set({ selectedOutboxEvent: selected.setSuccess(data) });
  },
});

export default create(devtools(store));
