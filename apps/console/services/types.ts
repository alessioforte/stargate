export type JsonPrimitive = string | number | boolean | null;
export type JsonValue =
  | JsonPrimitive
  | JsonValue[]
  | { [key: string]: JsonValue };

export type ApiMessageParams = Record<string, string | number | boolean | null>;

export interface ApiMessages {
  errors: Record<string, string>;
  messages: Record<string, string>;
}

export interface ApiMessageCatalog {
  schema: "stargate/i18n/v1";
  locale: string;
  fallbackLocale: string;
  version: string;
  messages: ApiMessages;
}

export interface List<T> {
  data: T[];
  limit: number;
  offset: number;
  total: number;
}

export interface CursorList<T> {
  data: T[];
  limit: number;
  nextCursor: string | null;
}

export interface SearchQuery {
  limit?: number;
  cursor?: string;
  q?: string;
}

export interface UsersQuery extends SearchQuery {
  /** Only members of this organization; omit to list everyone. */
  organizationId?: string;
}

export interface PaginationQuery {
  limit?: number;
  offset?: number;
}

export interface Query extends PaginationQuery {
  q?: string;
}

export interface MessageResponse {
  code: string;
  message: string;
  params?: ApiMessageParams;
}

export interface ComponentStatus {
  detail?: string | null;
  latencyMs: number;
  status: string;
}

export interface StoreStats {
  cacheHitRatio: number;
  estimatedMemoryBytes: number;
  totalKeys: number;
}

/** Who may create accounts (`SIGNUP_MODE`). */
export type SignupMode = "open" | "invite" | "closed";

/** Capabilities switched on for the server. */
export interface AdminFeatures {
  signupMode: SignupMode;
  signupAllowedDomains: string[];
  passwordlessLogin: boolean;
  console: boolean;
  socialProviders: string[];
}

export interface AuditStatus {
  relay: "running" | "paused" | "failing" | "disabled";
  pauseReason?: "consumer_backlog" | "group_missing";
  pendingEvents: number;
  oldestPendingAgeSecs: number;
  streamLength?: number;
  oldestUnconfirmedAgeSecs?: number;
  unarchivedEvents?: number;
  oldestUnarchivedAgeSecs?: number;
  deadLetteredEvents?: number;
  exhaustedEvents?: number;
  updatedAt: string;
}

export interface AdminHealth {
  audit?: AuditStatus;
  checkedAt: string;
  database: ComponentStatus;
  databaseBackend: string;
  features: AdminFeatures;
  limits: {
    storeDegraded: boolean;
    points: Record<string, boolean>;
  };
  name: string;
  redis?: ComponentStatus;
  runtimeProfile: string;
  stateBackend: string;
  status: string;
  store?: StoreStats;
  version: string;
}

export interface AdminMe {
  user: {
    email: string;
    id: string;
    name: string;
    picture: string | null;
  } | null;
  adminKeyId: string | null;
  authentication: {
    authenticatedAt: string | null;
    clientId: string | null;
    kind: "admin_key" | "oauth" | "session";
    sessionId: string | null;
    scopes: string[];
    tokenExpiresAt: string | null;
    tokenIssuedAt: string | null;
  };
  authorization: {
    permissions: AdminKeyPermission[];
    superAdmin: boolean;
  };
}

export interface AdminOverview {
  generatedAt: string;
  resources: {
    users: { total: number };
    organizations: { total: number };
    serviceAccounts: { total: number };
    oauthClients: {
      disabled: number;
      enabled: number;
      total: number;
    };
    apiKeys: {
      active: number;
      revoked: number;
      total: number;
    };
    adminKeys: {
      active: number;
      revoked: number;
      total: number;
    };
  };
  audit: {
    mode: "disabled" | "durable_only" | "relay";
    oldestPendingAt: string | null;
    pending: number;
  };
  gateway: {
    configVersion: number;
    policyRevision: string | null;
    routers: number;
    services: number;
    targets: number;
    upstreams: number;
  };
}

export interface AdminSessionUser {
  email: string;
  id: string;
  name: string;
}

export interface AdminSession {
  authenticatedAt: string;
  /** OIDC `amr` values: `pwd`, `otp`, `mfa`, `fed`. */
  authenticationMethods: string[];
  clientIds: string[];
  current: boolean;
  expiresAt: string;
  id: string;
  lastSeenAt: string;
  organizationId: string | null;
  user: AdminSessionUser;
}

export interface ListAdminSessionsQuery {
  clientId?: string;
  /** `nextCursor` of the previous page, with the same filters. */
  cursor?: string;
  limit?: number;
  organizationId?: string;
  userId?: string;
}

/** One page of sessions; `nextCursor` is `null` after the last page. */
export interface AdminSessionPage {
  data: AdminSession[];
  limit: number;
  nextCursor: string | null;
}

export interface SessionRevocationResponse {
  revoked: boolean;
  sessionId: string;
  userId: string;
}

export interface UserSessionsRevocationResponse {
  revokedSessions: number;
  userId: string;
}

export type Configuration = JsonValue;

export interface ConfigurationDocument {
  revision: string;
  version: number;
  updatedAt: string;
  updatedBy?: string | null;
  config: Configuration;
}

export interface UpdateConfigurationRequest {
  revision: string;
  config: Configuration;
}

export type UpdateConfigurationResponse = ConfigurationDocument & {
  activation: "applied" | "restart_required";
  durableQuotaWarning?: { quotas: string[]; message: string };
};

export type AccessControlEffect = "allow" | "deny";
export type AccessControlResourceAction =
  | "READ"
  | "WRITE"
  | "DELETE"
  | "CREATE"
  | "UPDATE"
  | "EXECUTE"
  | "ADMIN"
  | "*"
  | "ANY";

export interface AccessControlRule {
  action?: AccessControlResourceAction | null;
  condition?: string | null;
  description?: string | null;
  effect: AccessControlEffect;
  id?: string | null;
  line: number;
  resource: string;
  statement: string;
  subject: string;
}

export interface PolicyDiagnostic {
  line: number;
  message: string;
  statement: string;
}

export interface AccessControlRulesResponse {
  version: number;
  updatedAt: string;
  updatedBy?: string | null;
  content: string;
  diagnostics: PolicyDiagnostic[];
  revision: string;
  rules: AccessControlRule[];
  valid: boolean;
}

export interface UpdateAccessControlRulesRequest {
  content: string;
  revision: string;
}

export interface ValidateAccessControlRulesRequest {
  content: string;
}

export interface ValidateAccessControlRulesResponse {
  diagnostics: PolicyDiagnostic[];
  rules: AccessControlRule[];
  valid: boolean;
}

export interface EvaluateAccessControlRequest {
  action?: AccessControlResourceAction | null;
  context?: { [key: string]: JsonValue };
  resource: string;
  subject: string;
}

export interface EvaluateAccessControlResponse {
  allowCount: number;
  allowed: boolean;
  appliedPolicies: number[];
  denyCount: number;
  matchedPolicies: number[];
}

export type AccessControlSubjectType = "user" | "api_key";

export interface AccessControlCapabilityEnvironment {
  cityName?: string;
  countryCode?: string;
  countryName?: string;
  date?: string;
  dayOfWeek?: string;
  ipAddress?: string;
  time?: string;
  userAgent?: string;
}

export interface EvaluateAccessControlCapabilitiesRequest {
  attrs?: { [key: string]: JsonValue };
  env?: AccessControlCapabilityEnvironment;
  orgId?: string;
  orgRole?: string;
  subject: AccessControlSubjectType;
}

export interface AccessControlCapability {
  actions: Exclude<AccessControlResourceAction, "*" | "ANY">[];
  resource: string;
  unscopedAllowed: boolean;
}

export interface EvaluateAccessControlCapabilitiesResponse {
  capabilities: AccessControlCapability[];
  revision: string;
}

export const AdminKeyPermission = {
  UsersRead: "users:read",
  UsersCreate: "users:create",
  UsersInvite: "users:invite",
  UsersUpdate: "users:update",
  UsersUpdateAttrs: "users:update_attrs",
  UsersDelete: "users:delete",
  SuperAdminsRead: "super_admins:read",
  MembershipsRead: "memberships:read",
  MembershipsCreate: "memberships:create",
  MembershipsUpdate: "memberships:update",
  MembershipsDelete: "memberships:delete",
  SessionsRead: "sessions:read",
  SessionsRevoke: "sessions:revoke",
  OrganizationsRead: "organizations:read",
  OrganizationsCreate: "organizations:create",
  OrganizationsUpdate: "organizations:update",
  OrganizationsDelete: "organizations:delete",
  ApiKeysRead: "api_keys:read",
  ApiKeysCreate: "api_keys:create",
  ApiKeysUpdateAttrs: "api_keys:update_attrs",
  ApiKeysRevoke: "api_keys:revoke",
  ApiKeysDelete: "api_keys:delete",
  ServiceAccountsRead: "service_accounts:read",
  ServiceAccountsCreate: "service_accounts:create",
  ServiceAccountsUpdate: "service_accounts:update",
  ServiceAccountsDelete: "service_accounts:delete",
  OAuthClientsRead: "oauth_clients:read",
  OAuthClientsCreate: "oauth_clients:create",
  OAuthClientsUpdate: "oauth_clients:update",
  OAuthClientsUpdateStatus: "oauth_clients:update_status",
  OAuthClientsRotateSecret: "oauth_clients:rotate_secret",
  OAuthClientsDelete: "oauth_clients:delete",
  OAuthTokensIntrospect: "oauth_tokens:introspect",
  OAuthTokensRevoke: "oauth_tokens:revoke",
  ConfigurationsRead: "configurations:read",
  ConfigurationsUpdate: "configurations:update",
  AccessControlRead: "access_control:read",
  AccessControlUpdate: "access_control:update",
  AccessControlValidate: "access_control:validate",
  AccessControlEvaluate: "access_control:evaluate",
  AuditRead: "audit:read",
  HealthRead: "health:read",
  OverviewRead: "overview:read",
} as const;

export type AdminKeyPermission =
  (typeof AdminKeyPermission)[keyof typeof AdminKeyPermission];

export interface AdminKey {
  createdAt: string;
  id: string;
  label?: string | null;
  permissions: AdminKeyPermission[];
  allowedListeners?: string[] | null;
  revoked: boolean;
  updatedAt: string;
}

export interface CreateAdminKeyRequest {
  label?: string | null;
  permissions: AdminKeyPermission[];
  allowedListeners?: string[] | null;
}

export interface CreateAdminKeyResponse extends AdminKey {
  apiKey: string;
}

export interface UpdateAdminKeyRequest {
  permissions: AdminKeyPermission[];
  allowedListeners: string[] | null;
}

export type ApiKeyOwnerType = "user" | "service_account";

export interface ApiKeyQuery extends SearchQuery {
  ownerType?: ApiKeyOwnerType;
  serviceAccountId?: string;
  userId?: string;
}

export interface ApiKey {
  attrs: JsonValue;
  createdAt: string;
  id: string;
  label: string;
  revoked: boolean;
  updatedAt: string;
}

export interface CreateApiKeyRequest {
  attrs?: JsonValue;
  label: string;
  serviceAccountId?: string | null;
  userId?: string | null;
  /** Optional org binding for user API keys; the user must be a member. */
  orgId?: string | null;
}

export interface CreateApiKeyResponse extends ApiKey {
  apiKey: string;
}

export interface ApiKeyAttrsRequest {
  attrs: JsonValue;
}

export const OAuthGrantType = {
  AuthorizationCode: "authorization_code",
  ClientCredentials: "client_credentials",
  RefreshToken: "refresh_token",
} as const;

export type OAuthGrantType =
  (typeof OAuthGrantType)[keyof typeof OAuthGrantType];

export const OAuthResponseType = {
  Code: "code",
} as const;

export type OAuthResponseType =
  (typeof OAuthResponseType)[keyof typeof OAuthResponseType];

export const OAuthTokenEndpointAuthMethod = {
  None: "none",
  ClientSecretBasic: "client_secret_basic",
  ClientSecretPost: "client_secret_post",
  PrivateKeyJwt: "private_key_jwt",
} as const;

export type OAuthTokenEndpointAuthMethod =
  (typeof OAuthTokenEndpointAuthMethod)[keyof typeof OAuthTokenEndpointAuthMethod];

export interface OAuthClient {
  attrs: JsonValue;
  audiences: string[];
  clientId: string;
  createdAt: string;
  description?: string | null;
  enabled: boolean;
  grantTypes: OAuthGrantType[];
  name: string;
  redirectUris: string[];
  postLogoutRedirectUris: string[];
  backchannelLogoutUri?: string | null;
  backchannelLogoutSessionRequired: boolean;
  /** Login-initiation endpoint of the app (OpenID Connect Core 1.0 §4). */
  initiateLoginUri?: string | null;
  /** `private_key_jwt`: the client's public JWK Set, or the URL serving it. */
  jwks?: JsonValue | null;
  jwksUri?: string | null;
  responseTypes: OAuthResponseType[];
  scopes: string[];
  tokenEndpointAuthMethod: OAuthTokenEndpointAuthMethod;
  updatedAt: string;
}

export interface CreateOAuthClientRequest {
  attrs?: JsonValue;
  audiences?: string[] | null;
  clientId?: string | null;
  description?: string | null;
  grantTypes: OAuthGrantType[];
  name: string;
  redirectUris?: string[] | null;
  postLogoutRedirectUris?: string[] | null;
  backchannelLogoutUri?: string | null;
  backchannelLogoutSessionRequired?: boolean | null;
  initiateLoginUri?: string | null;
  jwks?: JsonValue | null;
  jwksUri?: string | null;
  responseTypes?: OAuthResponseType[] | null;
  scopes?: string[] | null;
  tokenEndpointAuthMethod?: OAuthTokenEndpointAuthMethod | null;
}

export interface CreateOAuthClientResponse extends OAuthClient {
  clientSecret?: string | null;
}

export interface UpdateOAuthClientRequest {
  attrs?: JsonValue;
  audiences?: string[];
  description?: string | null;
  grantTypes: OAuthGrantType[];
  name: string;
  redirectUris?: string[];
  postLogoutRedirectUris?: string[];
  backchannelLogoutUri?: string | null;
  backchannelLogoutSessionRequired?: boolean;
  initiateLoginUri?: string | null;
  jwks?: JsonValue | null;
  jwksUri?: string | null;
  responseTypes?: OAuthResponseType[];
  scopes?: string[];
  tokenEndpointAuthMethod: OAuthTokenEndpointAuthMethod;
}

export interface RotateOAuthClientSecretResponse extends OAuthClient {
  clientSecret: string;
}

export interface Organization {
  attrs?: JsonValue | null;
  createdAt: string;
  description?: string | null;
  id: string;
  name: string;
  updatedAt: string;
}

/** An organization a user belongs to, with the membership metadata. */
export interface UserOrganization extends Organization {
  role: string;
  memberSince: string;
}

export interface OrganizationMembershipRequest {
  /** Free-form role; convention: owner | admin | member. Defaults to member. */
  role?: string;
}

export interface InitialOrganizationMembershipRequest {
  organizationId: string;
  /** Free-form role; convention: owner | admin | member. Defaults to member. */
  role?: string;
}

export interface CreateOrganizationRequest {
  attrs?: JsonValue | null;
  description?: string | null;
  name: string;
}

export interface UpdateOrganizationRequest {
  attrs?: JsonValue | null;
  description?: string | null;
  name: string;
}

export interface ServiceAccount {
  attrs?: JsonValue | null;
  createdAt: string;
  description?: string | null;
  id: string;
  name: string;
  orgId?: string | null;
  updatedAt: string;
}

export interface CreateServiceAccountRequest {
  attrs?: JsonValue | null;
  description?: string | null;
  name: string;
  orgId?: string | null;
}

export interface UpdateServiceAccountRequest {
  attrs?: JsonValue | null;
  description?: string | null;
  name: string;
}

export interface User {
  attrs: JsonValue;
  createdAt: string;
  email: string;
  familyName?: string | null;
  givenName?: string | null;
  id: string;
  nickname: string;
  phoneNumber?: string | null;
  picture?: string | null;
  updatedAt: string;
}

export interface CreateUserRequest {
  attrs?: JsonValue;
  email: string;
  familyName?: string | null;
  givenName?: string | null;
  nickname?: string | null;
  password: string;
  phoneNumber?: string | null;
  picture?: string | null;
  membership?: InitialOrganizationMembershipRequest;
}

export interface CreateUserInvitationRequest {
  attrs?: JsonValue;
  email: string;
  familyName?: string | null;
  givenName?: string | null;
  locale?: string | null;
  nickname?: string | null;
  phoneNumber?: string | null;
  picture?: string | null;
  membership?: InitialOrganizationMembershipRequest;
  /** OAuth client of the app that receives the user after signup. */
  clientId?: string | null;
  /** `target_link_uri` for that app; only with `clientId`. */
  targetLinkUri?: string | null;
}

export type UserInvitationStatus = "pending" | "expired";

/** One row of the admin invitation list; the token is never exposed. */
export interface UserInvitation {
  attrs: JsonValue;
  clientId?: string | null;
  createdAt: string;
  email: string;
  expiresAt: string;
  familyName?: string | null;
  givenName?: string | null;
  id: string;
  invitedBy: string;
  invitedByType: string;
  locale: string;
  nickname?: string | null;
  organizationId?: string | null;
  phoneNumber?: string | null;
  picture?: string | null;
  role?: string | null;
  sentAt: string;
  status: UserInvitationStatus;
  targetLinkUri?: string | null;
}

export interface UpdateUserRequest {
  email: string;
  familyName?: string | null;
  givenName?: string | null;
  nickname?: string | null;
  phoneNumber?: string | null;
  picture?: string | null;
}

export interface UserAttrsRequest {
  attrs: JsonValue;
}

export type OutboxEventStatus =
  | "pending"
  | "published"
  | "archived"
  | "dead_lettered";

export type ArchiveOutcome = "stored" | "duplicate" | "dead_lettered";

export interface OutboxEvent {
  eventId: string;
  payload: JsonValue;
  seq: number;
  operationId: string | null;
  status: OutboxEventStatus;
  createdAt: string;
  /** Latest send to the raw stream. */
  publishedAt: string | null;
  publishAttempts?: number;
  nextPublishAt?: string;
  archiveOutcome?: ArchiveOutcome;
  /** Rejection code as received, possibly one this Console does not know. */
  archiveReason?: string;
  acknowledgedAt?: string;
}

export interface ListOutboxEventsQuery extends PaginationQuery {
  eventId?: string;
  operationId?: string;
  status?: OutboxEventStatus;
}
