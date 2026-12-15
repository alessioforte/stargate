import { StoreItem } from "./item";
import type {
  AccessControlRulesResponse,
  AdminHealth,
  AdminKey,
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
  ListOutboxEventsQuery,
  OAuthClient,
  Organization,
  CreateOrganizationRequest,
  UpdateOrganizationRequest,
  OutboxEvent,
  UpdateAdminKeyRequest,
  RotateOAuthClientSecretResponse,
  ServiceAccount,
  CreateServiceAccountRequest,
  UpdateServiceAccountRequest,
  UpdateOAuthClientRequest,
  UserOrganization,
  User,
  CreateUserRequest,
  CreateUserInvitationRequest,
  UpdateUserRequest,
  UserInvitation,
  Query,
  SearchQuery,
  UsersQuery,
  CursorList,
  JsonValue,
  UpdateAccessControlRulesRequest,
  ValidateAccessControlRulesRequest,
  ValidateAccessControlRulesResponse,
  EvaluateAccessControlRequest,
  EvaluateAccessControlResponse,
  EvaluateAccessControlCapabilitiesRequest,
  EvaluateAccessControlCapabilitiesResponse,
} from "@/services/types";

export interface AppMessage {
  type: "info" | "success" | "warning" | "error";
  text: string;
}

export type AdminSessionStatus = "checking" | "redirecting" | "ready" | "error";

export interface AdminStatus {
  apiName: string;
  databaseStatus: string;
  status: string;
  storeStatus: string;
  version: string;
}

export type AdminSessionResult =
  | { status: "ready" }
  | { status: "redirecting" }
  | { status: "error"; message: string };

export interface OAuthCallbackParams {
  code: string | null;
  error: string | null;
  errorDescription: string | null;
  state: string | null;
}

export type OAuthCallbackResult =
  | { status: "success"; returnPath: string }
  | { status: "redirecting" }
  | { status: "error"; message: string };

export interface SelectOption {
  label: string;
  value: string;
}

export interface State {
  adminError: string | null;
  adminErrorTemporary: boolean;
  adminReturnPath: string;
  adminSessionStatus: AdminSessionStatus;
  adminSessionWarning: boolean;
  adminHealth: StoreItem<AdminHealth>;
  adminMe: AdminMe | null;
  adminOverview: StoreItem<AdminOverview>;
  adminSessions: StoreItem<AdminSessionPage>;
  adminSessionsQuery: ListAdminSessionsQuery;
  adminStatus: AdminStatus | null;
  message: AppMessage | null;
  loading: boolean;
  language: string;

  accessControlRules: StoreItem<AccessControlRulesResponse>;
  accessControlValidation: StoreItem<ValidateAccessControlRulesResponse>;
  accessControlEvaluation: StoreItem<EvaluateAccessControlResponse>;
  accessControlCapabilitiesEvaluation: StoreItem<EvaluateAccessControlCapabilitiesResponse>;
  adminKeys: StoreItem<List<AdminKey>>;
  adminKeysQuery: Query;
  apiKeys: StoreItem<CursorList<ApiKey>>;
  apiKeysQuery: ApiKeyQuery;
  configuration: StoreItem<ConfigurationDocument>;
  configurationConflict: StoreItem<ConfigurationDocument> | null;
  accessControlRulesConflict: StoreItem<AccessControlRulesResponse> | null;
  oauthClients: StoreItem<CursorList<OAuthClient>>;
  oauthClientsQuery: SearchQuery;
  organizations: StoreItem<CursorList<Organization>>;
  organizationsQuery: SearchQuery;
  serviceAccounts: StoreItem<CursorList<ServiceAccount>>;
  serviceAccountsQuery: SearchQuery;
  users: StoreItem<CursorList<User>>;
  usersQuery: UsersQuery;
  userInvitations: StoreItem<CursorList<UserInvitation>>;
  userInvitationsQuery: SearchQuery;
  userOrganizations: StoreItem<UserOrganization[], string>;
  superAdminUsers: StoreItem<List<User>>;
  outboxEvents: StoreItem<List<OutboxEvent>>;
  outboxEventsQuery: ListOutboxEventsQuery;
  selectedOutboxEvent: StoreItem<OutboxEvent>;
}

export interface Actions {
  clearAdminError: () => void;
  completeOAuthCallback: (
    params: OAuthCallbackParams,
  ) => Promise<OAuthCallbackResult>;
  ensureAdminSession: (returnPath: string) => Promise<AdminSessionResult>;
  retryAdminSession: () => Promise<AdminSessionResult>;
  getAdminHealth: () => Promise<void>;
  getAdminOverview: () => Promise<void>;
  getAdminSessions: (query?: ListAdminSessionsQuery) => Promise<void>;
  revokeAdminSession: (sessionId: string) => Promise<boolean>;
  revokeUserSessions: (userId: string) => Promise<boolean>;
  logout: (returnPath: string) => Promise<void>;
  signIn: (returnPath: string) => Promise<AdminSessionResult>;
  setLanguage: (lang: "en" | "it") => void;
  loadApiMessages: (locale?: "en" | "it") => Promise<void>;

  getAdminKeys: (query?: Query) => Promise<void>;
  createAdminKey: (
    adminKey: CreateAdminKeyRequest,
  ) => Promise<CreateAdminKeyResponse | null>;
  updateAdminKey: (
    id: string,
    adminKey: UpdateAdminKeyRequest,
  ) => Promise<AdminKey | null>;
  revokeAdminKey: (id: string) => Promise<boolean>;

  getApiKeys: (query?: ApiKeyQuery) => Promise<void>;
  createApiKey: (
    apiKey: CreateApiKeyRequest,
  ) => Promise<CreateApiKeyResponse | null>;
  updateApiKeyAttrs: (id: string, attrs: JsonValue) => Promise<ApiKey | null>;
  revokeApiKey: (id: string) => Promise<boolean>;
  deleteApiKey: (id: string) => Promise<boolean>;

  getConfigurations: () => Promise<void>;
  resolveActorEmail: (actorId?: string | null) => string | undefined;
  updateConfigurations: (
    configuration: Configuration,
    revision?: string,
  ) => Promise<boolean>;
  refreshConfigurationConflict: () => Promise<void>;
  reloadConfigurationConflict: () => void;
  overwriteConfigurations: (configuration: Configuration) => Promise<boolean>;
  refreshAccessControlRulesConflict: () => Promise<void>;
  reloadAccessControlRulesConflict: () => AccessControlRulesResponse | null;
  overwriteAccessControlRules: (
    content: string,
  ) => Promise<AccessControlRulesResponse | null>;

  getAccessControlRules: () => Promise<void>;
  updateAccessControlRules: (
    request: UpdateAccessControlRulesRequest,
  ) => Promise<AccessControlRulesResponse | null>;
  validateAccessControlRules: (
    request: ValidateAccessControlRulesRequest,
  ) => Promise<ValidateAccessControlRulesResponse | null>;
  evaluateAccessControlRules: (
    request: EvaluateAccessControlRequest,
  ) => Promise<EvaluateAccessControlResponse | null>;
  evaluateAccessControlCapabilities: (
    request: EvaluateAccessControlCapabilitiesRequest,
  ) => Promise<EvaluateAccessControlCapabilitiesResponse | null>;

  getOAuthClients: (query?: SearchQuery) => Promise<void>;
  createOAuthClient: (
    oauthClient: CreateOAuthClientRequest,
  ) => Promise<CreateOAuthClientResponse | null>;
  updateOAuthClient: (
    clientId: string,
    oauthClient: UpdateOAuthClientRequest,
  ) => Promise<OAuthClient | null>;
  enableOAuthClient: (clientId: string) => Promise<OAuthClient | null>;
  disableOAuthClient: (clientId: string) => Promise<OAuthClient | null>;
  deleteOAuthClient: (clientId: string) => Promise<boolean>;
  rotateOAuthClientSecret: (
    clientId: string,
  ) => Promise<RotateOAuthClientSecretResponse | null>;

  getOrganizations: (query?: SearchQuery) => Promise<void>;
  searchOrganizationOptions: (
    query: string,
    excludedIds?: string[],
  ) => Promise<SelectOption[]>;
  createOrganization: (
    organization: CreateOrganizationRequest,
  ) => Promise<Organization | null>;
  updateOrganization: (
    id: string,
    organization: UpdateOrganizationRequest,
  ) => Promise<Organization | null>;
  deleteOrganization: (id: string) => Promise<boolean>;

  getServiceAccounts: (query?: SearchQuery) => Promise<void>;
  searchServiceAccountOptions: (query: string) => Promise<SelectOption[]>;
  createServiceAccount: (
    serviceAccount: CreateServiceAccountRequest,
  ) => Promise<ServiceAccount | null>;
  updateServiceAccount: (
    id: string,
    serviceAccount: UpdateServiceAccountRequest,
  ) => Promise<ServiceAccount | null>;
  deleteServiceAccount: (id: string) => Promise<boolean>;

  getUsers: (query?: UsersQuery) => Promise<void>;
  searchUserOptions: (query: string) => Promise<SelectOption[]>;
  getSuperAdminUsers: (query?: Query) => Promise<void>;
  createUser: (user: CreateUserRequest) => Promise<User | null>;
  inviteUser: (user: CreateUserInvitationRequest) => Promise<boolean>;
  getUserInvitations: (query?: SearchQuery) => Promise<void>;
  resendUserInvitation: (id: string) => Promise<void>;
  revokeUserInvitation: (id: string) => Promise<void>;
  updateUser: (id: string, user: UpdateUserRequest) => Promise<User | null>;
  deleteUser: (id: string) => Promise<boolean>;
  updateUserAttrs: (id: string, attrs: JsonValue) => Promise<User | null>;
  getUserOrganizations: (id: string) => Promise<void>;
  getUserOrganizationOptions: (id: string) => Promise<SelectOption[]>;
  upsertUserOrganization: (
    id: string,
    orgId: string,
    role: string,
  ) => Promise<boolean>;
  removeUserOrganization: (id: string, orgId: string) => Promise<boolean>;

  getOutboxEvents: (query?: ListOutboxEventsQuery) => Promise<void>;
  getOutboxEvent: (eventId: string) => Promise<void>;
}
