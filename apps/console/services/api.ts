import type { AxiosRequestConfig } from "axios";
import { errorResponseFromPayload } from "./http";
import type { Http, Response as HttpResponse } from "./http";
import type {
  AccessControlRulesResponse,
  ApiMessageCatalog,
  AdminHealth,
  AdminMe,
  AdminOverview,
  AdminSessionPage,
  AdminKey,
  ApiKey,
  ApiKeyAttrsRequest,
  ApiKeyQuery,
  ConfigurationDocument,
  UpdateConfigurationRequest,
  UpdateConfigurationResponse,
  CreateAdminKeyRequest,
  CreateAdminKeyResponse,
  CreateApiKeyRequest,
  CreateApiKeyResponse,
  CreateOAuthClientRequest,
  CreateOAuthClientResponse,
  CreateOrganizationRequest,
  CreateServiceAccountRequest,
  CreateUserRequest,
  CreateUserInvitationRequest,
  EvaluateAccessControlRequest,
  EvaluateAccessControlResponse,
  EvaluateAccessControlCapabilitiesRequest,
  EvaluateAccessControlCapabilitiesResponse,
  List,
  ListAdminSessionsQuery,
  ListOutboxEventsQuery,
  MessageResponse,
  OAuthClient,
  Organization,
  OutboxEvent,
  Query,
  SearchQuery,
  CursorList,
  RotateOAuthClientSecretResponse,
  SessionRevocationResponse,
  ServiceAccount,
  UpdateAccessControlRulesRequest,
  UpdateAdminKeyRequest,
  UpdateOAuthClientRequest,
  OrganizationMembershipRequest,
  UpdateOrganizationRequest,
  UpdateServiceAccountRequest,
  UpdateUserRequest,
  User,
  UserInvitation,
  UserSessionsRevocationResponse,
  UserAttrsRequest,
  UsersQuery,
  UserOrganization,
  ValidateAccessControlRulesRequest,
  ValidateAccessControlRulesResponse,
} from "./types";

function isHealthDocument(value: unknown): value is AdminHealth {
  if (!value || typeof value !== "object" || !("database" in value)) {
    return false;
  }
  const database = (value as { database?: unknown }).database;
  return Boolean(database) && typeof database === "object";
}

export default class AdminApiService {
  private readonly http: Http;
  private readonly issuerHttp: Http;

  constructor(http: Http, issuerHttp: Http) {
    this.http = http;
    this.issuerHttp = issuerHttp;
  }

  private request<T>(config: AxiosRequestConfig): Promise<HttpResponse<T>> {
    return this.http.authRequest<T>({ ...config, url: `/admin${config.url}` });
  }

  getApiMessages(locale: string) {
    return this.issuerHttp.request<ApiMessageCatalog>({
      url: `/i18n/${encodeURIComponent(locale)}`,
      method: "GET",
    });
  }

  /** Persist the signed-in user's language in `users.attrs.locale`. */
  updateProfile(locale: string) {
    return this.issuerHttp.authRequest<unknown>({
      url: "/account/profile",
      method: "PUT",
      data: { locale },
    });
  }

  async getAdminHealth(): Promise<HttpResponse<AdminHealth>> {
    const response = await this.request<unknown>({
      url: "/health",
      method: "GET",
      validateStatus: (status) => status === 200 || status === 503,
    });
    if (response.error) {
      return response as HttpResponse<AdminHealth>;
    }
    if (response.status === 503 && !isHealthDocument(response.data)) {
      return errorResponseFromPayload<AdminHealth>(
        response.data,
        response.status,
        response.headers,
      );
    }
    return { ...response, data: response.data as AdminHealth | null };
  }

  getAdminMe() {
    return this.request<AdminMe>({
      url: "/me",
      method: "GET",
    });
  }

  getAdminOverview() {
    return this.request<AdminOverview>({
      url: "/overview",
      method: "GET",
    });
  }

  getAdminSessions(query?: ListAdminSessionsQuery) {
    return this.request<AdminSessionPage>({
      url: "/sessions",
      method: "GET",
      params: query,
    });
  }

  revokeAdminSession(sessionId: string) {
    return this.request<SessionRevocationResponse>({
      url: `/sessions/${encodeURIComponent(sessionId)}`,
      method: "DELETE",
    });
  }

  revokeUserSessions(userId: string) {
    return this.request<UserSessionsRevocationResponse>({
      url: `/users/${encodeURIComponent(userId)}/sessions`,
      method: "DELETE",
    });
  }

  getConfigurations() {
    return this.request<ConfigurationDocument>({
      url: "/configurations",
      method: "GET",
    });
  }

  updateConfigurations(body: UpdateConfigurationRequest) {
    return this.request<UpdateConfigurationResponse>({
      url: "/configurations",
      method: "PUT",
      data: body,
    });
  }

  getAccessControlRules() {
    return this.request<AccessControlRulesResponse>({
      url: "/access-control/rules",
      method: "GET",
    });
  }

  updateAccessControlRules(body: UpdateAccessControlRulesRequest) {
    return this.request<AccessControlRulesResponse>({
      url: "/access-control/rules",
      method: "PUT",
      data: body,
    });
  }

  validateAccessControlRules(body: ValidateAccessControlRulesRequest) {
    return this.request<ValidateAccessControlRulesResponse>({
      url: "/access-control/rules/validate",
      method: "POST",
      data: body,
    });
  }

  evaluateAccessControlRules(body: EvaluateAccessControlRequest) {
    return this.request<EvaluateAccessControlResponse>({
      url: "/access-control/rules/evaluate",
      method: "POST",
      data: body,
    });
  }

  evaluateAccessControlCapabilities(
    body: EvaluateAccessControlCapabilitiesRequest,
  ) {
    return this.request<EvaluateAccessControlCapabilitiesResponse>({
      url: "/access-control/capabilities/evaluate",
      method: "POST",
      data: body,
    });
  }

  getAdminKeys(query?: Query) {
    return this.request<List<AdminKey>>({
      url: "/admin-keys",
      method: "GET",
      params: query,
    });
  }

  createAdminKey(body: CreateAdminKeyRequest) {
    return this.request<CreateAdminKeyResponse>({
      url: "/admin-keys",
      method: "POST",
      data: body,
    });
  }

  updateAdminKey(id: string, body: UpdateAdminKeyRequest) {
    return this.request<AdminKey>({
      url: `/admin-keys/${encodeURIComponent(id)}`,
      method: "PUT",
      data: body,
    });
  }

  revokeAdminKey(id: string) {
    return this.request<MessageResponse>({
      url: `/admin-keys/${encodeURIComponent(id)}/revoke`,
      method: "PUT",
    });
  }

  getApiKeys(query?: ApiKeyQuery) {
    return this.request<CursorList<ApiKey>>({
      url: "/api-keys",
      method: "GET",
      params: query,
    });
  }

  createApiKey(body: CreateApiKeyRequest) {
    return this.request<CreateApiKeyResponse>({
      url: "/api-keys",
      method: "POST",
      data: body,
    });
  }

  deleteApiKey(id: string) {
    return this.request<MessageResponse>({
      url: `/api-keys/${encodeURIComponent(id)}`,
      method: "DELETE",
    });
  }

  updateApiKeyAttrs(id: string, body: ApiKeyAttrsRequest) {
    return this.request<ApiKey>({
      url: `/api-keys/${encodeURIComponent(id)}/attrs`,
      method: "PUT",
      data: body,
    });
  }

  revokeApiKey(id: string) {
    return this.request<MessageResponse>({
      url: `/api-keys/${encodeURIComponent(id)}/revoke`,
      method: "PUT",
    });
  }

  getOAuthClients(query?: SearchQuery) {
    return this.request<CursorList<OAuthClient>>({
      url: "/oauth/clients",
      method: "GET",
      params: query,
    });
  }

  createOAuthClient(body: CreateOAuthClientRequest) {
    return this.request<CreateOAuthClientResponse>({
      url: "/oauth/clients",
      method: "POST",
      data: body,
    });
  }

  updateOAuthClient(clientId: string, body: UpdateOAuthClientRequest) {
    return this.request<OAuthClient>({
      url: `/oauth/clients/${encodeURIComponent(clientId)}`,
      method: "PUT",
      data: body,
    });
  }

  deleteOAuthClient(clientId: string) {
    return this.request<MessageResponse>({
      url: `/oauth/clients/${encodeURIComponent(clientId)}`,
      method: "DELETE",
    });
  }

  disableOAuthClient(clientId: string) {
    return this.request<OAuthClient>({
      url: `/oauth/clients/${encodeURIComponent(clientId)}/disable`,
      method: "PUT",
    });
  }

  enableOAuthClient(clientId: string) {
    return this.request<OAuthClient>({
      url: `/oauth/clients/${encodeURIComponent(clientId)}/enable`,
      method: "PUT",
    });
  }

  rotateOAuthClientSecret(clientId: string) {
    return this.request<RotateOAuthClientSecretResponse>({
      url: `/oauth/clients/${encodeURIComponent(clientId)}/rotate-secret`,
      method: "PUT",
    });
  }

  getOrganizations(query?: SearchQuery) {
    return this.request<CursorList<Organization>>({
      url: "/organizations",
      method: "GET",
      params: query,
    });
  }

  createOrganization(body: CreateOrganizationRequest) {
    return this.request<Organization>({
      url: "/organizations",
      method: "POST",
      data: body,
    });
  }

  updateOrganization(id: string, body: UpdateOrganizationRequest) {
    return this.request<Organization>({
      url: `/organizations/${encodeURIComponent(id)}`,
      method: "PUT",
      data: body,
    });
  }

  deleteOrganization(id: string) {
    return this.request<MessageResponse>({
      url: `/organizations/${encodeURIComponent(id)}`,
      method: "DELETE",
    });
  }

  getServiceAccounts(query?: SearchQuery) {
    return this.request<CursorList<ServiceAccount>>({
      url: "/service-accounts",
      method: "GET",
      params: query,
    });
  }

  createServiceAccount(body: CreateServiceAccountRequest) {
    return this.request<ServiceAccount>({
      url: "/service-accounts",
      method: "POST",
      data: body,
    });
  }

  updateServiceAccount(id: string, body: UpdateServiceAccountRequest) {
    return this.request<ServiceAccount>({
      url: `/service-accounts/${encodeURIComponent(id)}`,
      method: "PUT",
      data: body,
    });
  }

  deleteServiceAccount(id: string) {
    return this.request<MessageResponse>({
      url: `/service-accounts/${encodeURIComponent(id)}`,
      method: "DELETE",
    });
  }

  getUsers(query?: UsersQuery) {
    return this.request<CursorList<User>>({
      url: "/users",
      method: "GET",
      params: query,
    });
  }

  getSuperAdminUsers() {
    return this.request<List<User>>({
      url: "/users/super-admins",
      method: "GET",
    });
  }

  createUser(body: CreateUserRequest) {
    return this.request<User>({
      url: "/users",
      method: "POST",
      data: body,
    });
  }

  inviteUser(body: CreateUserInvitationRequest) {
    return this.request<MessageResponse>({
      url: "/users/invitations",
      method: "POST",
      data: body,
    });
  }

  getUserInvitations(query?: SearchQuery) {
    return this.request<CursorList<UserInvitation>>({
      url: "/users/invitations",
      method: "GET",
      params: query,
    });
  }

  resendUserInvitation(id: string) {
    return this.request<UserInvitation>({
      url: `/users/invitations/${encodeURIComponent(id)}/resend`,
      method: "POST",
    });
  }

  revokeUserInvitation(id: string) {
    return this.request<MessageResponse>({
      url: `/users/invitations/${encodeURIComponent(id)}`,
      method: "DELETE",
    });
  }

  updateUser(id: string, body: UpdateUserRequest) {
    return this.request<User>({
      url: `/users/${encodeURIComponent(id)}`,
      method: "PUT",
      data: body,
    });
  }

  deleteUser(id: string) {
    return this.request<MessageResponse>({
      url: `/users/${encodeURIComponent(id)}`,
      method: "DELETE",
    });
  }

  updateUserAttrs(id: string, body: UserAttrsRequest) {
    return this.request<User>({
      url: `/users/${encodeURIComponent(id)}/attrs`,
      method: "PUT",
      data: body,
    });
  }

  getUserOrganizations(id: string) {
    return this.request<UserOrganization[]>({
      url: `/users/${encodeURIComponent(id)}/organizations`,
      method: "GET",
    });
  }

  /** Upsert: adds the membership or updates the role of an existing one. */
  addUserToOrganization(
    id: string,
    orgId: string,
    body?: OrganizationMembershipRequest,
  ) {
    return this.request<MessageResponse>({
      url: `/users/${encodeURIComponent(id)}/organizations/${encodeURIComponent(orgId)}`,
      method: "PUT",
      data: body,
    });
  }

  removeUserFromOrganization(id: string, orgId: string) {
    return this.request<MessageResponse>({
      url: `/users/${encodeURIComponent(id)}/organizations/${encodeURIComponent(orgId)}`,
      method: "DELETE",
    });
  }

  getOutboxEvents(query?: ListOutboxEventsQuery) {
    return this.request<List<OutboxEvent>>({
      url: "/outbox-events",
      method: "GET",
      params: query,
    });
  }

  getOutboxEvent(eventId: string) {
    return this.request<OutboxEvent>({
      url: `/outbox-events/${encodeURIComponent(eventId)}`,
      method: "GET",
    });
  }
}
