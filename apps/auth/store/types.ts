import type {
  AccountOrganization,
  ConsentPromptResponse,
  FeaturesResponse,
  FlowContinuation,
  LoginMFAResponse,
  LoginRequest,
  LoginResponse,
  OtpChallengeResponse,
  SignupCompleteRequest,
  SignupVerificationResponse,
} from "@/services/types";
import type {
  PendingMfaChallenge,
  PendingPasswordlessChallenge,
} from "@/lib/auth-flow";
import type { MessageReference } from "@/i18n/api-messages";

export interface AppMessage {
  type: "info" | "success" | "warning" | "error";
  text: MessageReference;
}

export type AuthStatus =
  | "idle"
  | "loading"
  | "mfa_required"
  | "authenticated"
  | "error";

export type AuthActionResult =
  | {
      status: "authenticated";
      tokens: LoginResponse;
    }
  | {
      status: "mfa_required";
      challenge: LoginMFAResponse;
    }
  | {
      status: "error";
      message: MessageReference;
    };

export type ChallengeActionResult =
  | {
      status: "challenge_sent";
      challenge: OtpChallengeResponse;
    }
  | {
      status: "error";
      message: MessageReference;
    };

export type LinkError =
  | "expired_invitation"
  | "invalid_signup"
  | "invalid_reset"
  | "unavailable";

export type LinkVerificationResult =
  | { status: "success" }
  | { status: "error"; reason: LinkError };

export type MessageActionResult =
  | {
      status: "success";
      message: MessageReference;
      /** Set when the flow started in an app that should receive the user. */
      continuation?: FlowContinuation;
    }
  | {
      status: "error";
      message: MessageReference;
      linkError?: LinkError;
    };

export type SignupLoadResult =
  | {
      status: "success";
      signup: SignupVerificationResponse;
    }
  | {
      status: "error";
      reason: LinkError;
    };

export type OrganizationsLoadResult =
  | {
      status: "success";
      organizations: AccountOrganization[];
    }
  | {
      status: "error";
      message: MessageReference;
    };

export type ConsentLoadResult =
  | {
      status: "success";
      prompt: ConsentPromptResponse;
    }
  | {
      status: "error";
      message: MessageReference;
    };

export type StepUpStartResult =
  | {
      status: "success";
      challenge: OtpChallengeResponse;
    }
  | {
      status: "error";
      message: MessageReference;
    };

export type StepUpVerifyResult =
  | {
      status: "success";
      redirectTo: string;
    }
  | {
      status: "error";
      message: MessageReference;
    };

export type ConsentDecisionResult =
  | {
      status: "success";
      redirectTo: string;
    }
  | {
      status: "error";
      message: MessageReference;
    };

export interface State {
  /** Null until loaded after hydration, so prerendered pages render without it. */
  features: FeaturesResponse | null;
  accountOrganizations: AccountOrganization[] | null;
  message: AppMessage | null;
  loading: boolean;
  authStatus: AuthStatus;
  pendingMfa: PendingMfaChallenge | null;
  pendingPasswordless: PendingPasswordlessChallenge | null;
  signup: SignupVerificationResponse | null;
  tokens: LoginResponse | null;
  error: MessageReference | null;
  organizationError: MessageReference | null;
  organizationSwitchingId: string | null;
  consentPrompt: ConsentPromptResponse | null;
  consentError: MessageReference | null;
  consentSubmitting: boolean;
  stepUpChallenge: OtpChallengeResponse | null;
  stepUpError: MessageReference | null;
  stepUpSubmitting: boolean;
  language: string;
}

export interface Actions {
  initializePreferences: () => void;
  setLanguage: (lang: "en" | "it") => void;
  loadApiMessages: (locale?: "en" | "it") => Promise<void>;
  loadFeatures: () => Promise<void>;
  login: (credentials: LoginRequest) => Promise<AuthActionResult>;
  resumeLoginMfa: (challengeId: string | null) => void;
  verifyMFAChallenge: (
    challengeId: string,
    code: string,
  ) => Promise<AuthActionResult>;
  requestPasswordlessLogin: (email: string) => Promise<ChallengeActionResult>;
  verifyPasswordlessLogin: (
    challengeId: string,
    code: string,
  ) => Promise<AuthActionResult>;
  forgotPassword: (
    email: string,
    interactionId?: string | null,
  ) => Promise<MessageActionResult>;
  requestSignup: (
    email: string,
    interactionId?: string | null,
  ) => Promise<MessageActionResult>;
  verifyPasswordReset: (token: string) => Promise<LinkVerificationResult>;
  changePassword: (
    password: string,
    token: string,
  ) => Promise<MessageActionResult>;
  loadSignup: (token: string) => Promise<SignupLoadResult>;
  completeSignup: (
    payload: SignupCompleteRequest,
  ) => Promise<MessageActionResult>;
  loadAccountOrganizations: () => Promise<OrganizationsLoadResult>;
  switchOrganization: (orgId: string) => Promise<MessageActionResult>;
  loadConsentPrompt: (interactionId: string) => Promise<ConsentLoadResult>;
  decideConsent: (
    interactionId: string,
    approve: boolean,
  ) => Promise<ConsentDecisionResult>;
  startStepUp: () => Promise<StepUpStartResult>;
  verifyStepUp: (
    interactionId: string,
    code: string,
  ) => Promise<StepUpVerifyResult>;
  clearAuthError: () => void;
}
