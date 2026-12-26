import { Http } from "./http";
import type {
  AccountOrganizationsResponse,
  ApiMessageCatalog,
  ConsentDecisionResponse,
  ConsentPromptResponse,
  FeaturesResponse,
  LoginRequest,
  LoginMFAResponse,
  LoginResponse,
  GeneralResponse,
  MFAMethodsResponse,
  MfaVerificationResponse,
  MessageWithContinuation,
  OtpChallengeResponse,
  SignupCompleteRequest,
  SignupVerificationResponse,
  SwitchOrganizationResponse,
} from "./types";

export default class AuthService {
  private readonly http: Http;
  private readonly baseURL: string;

  constructor(http: Http, baseURL: string) {
    this.http = http;
    this.baseURL = baseURL;
  }

  async getApiMessages(locale: string) {
    return this.http.request<ApiMessageCatalog>({
      method: "GET",
      url: `${this.baseURL}/i18n/${encodeURIComponent(locale)}`,
    });
  }

  /** Persist the signed-in user's language in `users.attrs.locale`. */
  async updateProfile(locale: string) {
    return this.http.request<GeneralResponse>({
      method: "PUT",
      url: `${this.baseURL}/account/profile`,
      data: { locale },
    });
  }

  async login(payload: LoginRequest) {
    const response = await this.http.request<LoginResponse | LoginMFAResponse>({
      method: "POST",
      url: `${this.baseURL}/account/login`,
      data: payload,
    });
    return response;
  }

  async passwordlessLogin(email: string) {
    const response = await this.http.request<OtpChallengeResponse>({
      method: "POST",
      url: `${this.baseURL}/account/login/otp/email`,
      data: { email },
    });
    return response;
  }

  async verifyPasswordlessLogin(challengeId: string, code: string) {
    const response = await this.http.request<LoginResponse>({
      method: "PUT",
      url: `${this.baseURL}/account/login/otp/email`,
      data: { challengeId, code },
    });
    return response;
  }

  async forgotPassword(email: string, interactionId?: string | null) {
    const response = await this.http.request<GeneralResponse>({
      method: "POST",
      url: `${this.baseURL}/account/credentials`,
      data: { email, interactionId: interactionId ?? null },
    });
    return response;
  }

  async verifyPasswordReset(token: string) {
    return this.http.request<void>({
      method: "GET",
      url: `${this.baseURL}/account/credentials`,
      headers: { Authorization: `Bearer ${token}` },
    });
  }

  async changePassword(password: string, token: string) {
    const response = await this.http.request<MessageWithContinuation>({
      method: "PUT",
      url: `${this.baseURL}/account/credentials`,
      data: { password, token },
    });
    return response;
  }

  async getFeatures() {
    return this.http.request<FeaturesResponse>({
      method: "GET",
      url: `${this.baseURL}/account/features`,
    });
  }

  async requestSignup(
    email: string,
    locale: string,
    interactionId?: string | null,
  ) {
    const response = await this.http.request<GeneralResponse>({
      method: "POST",
      url: `${this.baseURL}/signup`,
      data: { email, interactionId: interactionId ?? null },
      headers: { "Accept-Language": locale },
    });
    return response;
  }

  async getSignup(token: string) {
    const response = await this.http.request<SignupVerificationResponse>({
      method: "GET",
      url: `${this.baseURL}/signup`,
      headers: { Authorization: `Bearer ${token}` },
    });
    return response;
  }

  async completeSignup(payload: SignupCompleteRequest) {
    const response = await this.http.request<MessageWithContinuation>({
      method: "PUT",
      url: `${this.baseURL}/signup`,
      data: payload,
    });
    return response;
  }

  async verifyMFAChallenge(challengeId: string, code: string) {
    const response = await this.http.request<LoginResponse>({
      method: "PUT",
      url: `${this.baseURL}/account/login/mfa/challenges/${encodeURIComponent(challengeId)}`,
      data: { code },
    });
    return response;
  }

  async getMFAMethods() {
    const response = await this.http.request<MFAMethodsResponse>({
      method: "GET",
      url: `${this.baseURL}/account/mfa/methods`,
    });
    return response;
  }

  async logout() {
    const response = await this.http.request<GeneralResponse>({
      method: "DELETE",
      url: `${this.baseURL}/account/logout`,
    });
    return response;
  }

  /** The session cookie authenticates these; no bearer token needed. */
  async getOrganizations() {
    const response = await this.http.request<AccountOrganizationsResponse>({
      method: "GET",
      url: `${this.baseURL}/account/organizations`,
    });
    return response;
  }

  /**
   * Email code for the signed-in session (session cookie). Verifying it adds
   * a factor to the session, which an application may require (OIDC step-up).
   */
  async startSessionMfaChallenge(purpose: string) {
    const response = await this.http.request<OtpChallengeResponse>({
      method: "POST",
      url: `${this.baseURL}/account/mfa/challenges`,
      data: { method: "email", purpose },
    });
    return response;
  }

  async verifySessionMfaChallenge(challengeId: string, code: string) {
    const response = await this.http.request<MfaVerificationResponse>({
      method: "PUT",
      url: `${this.baseURL}/account/mfa/challenges/${encodeURIComponent(challengeId)}`,
      data: { code },
    });
    return response;
  }

  /** Authorization request waiting for the signed-in user's consent. */
  async getConsentPrompt(interactionId: string) {
    const response = await this.http.request<ConsentPromptResponse>({
      method: "GET",
      url: `${this.baseURL}/oauth/interactions/${encodeURIComponent(interactionId)}`,
    });
    return response;
  }

  async decideConsent(interactionId: string, approve: boolean) {
    const response = await this.http.request<ConsentDecisionResponse>({
      method: "POST",
      url: `${this.baseURL}/oauth/interactions/${encodeURIComponent(interactionId)}/consent`,
      data: { approve },
    });
    return response;
  }

  /**
   * Issues a fresh token pair (and session cookie) acting in the given org.
   * The previous session keeps working until it expires (fork semantics).
   */
  async switchOrganization(orgId: string) {
    const response = await this.http.request<SwitchOrganizationResponse>({
      method: "PUT",
      url: `${this.baseURL}/account/session/organization`,
      data: { orgId },
    });
    return response;
  }
}
