import { create, type StateCreator } from "zustand";
import { devtools } from "zustand/middleware";
import {
  clearPendingMfa,
  clearPendingPasswordless,
  getPendingMfa,
  storePendingMfa,
  storePendingPasswordless,
} from "@/lib/auth-flow";
import { getAuthAppConfig } from "@/lib/env";
import { initializePreferences, saveLanguage } from "@/lib/preferences";
import services from "@/services";
import type {
  FeaturesResponse,
  FlowContinuation,
  LoginMFAResponse,
  LoginResponse,
  MessageWithContinuation,
} from "@/services/types";
import type {
  State,
  Actions,
  AuthActionResult,
  ChallengeActionResult,
  MessageActionResult,
  OrganizationsLoadResult,
  LinkError,
} from "./types";
import {
  registerApiMessageCatalog,
  apiMessage,
  type MessageReference,
} from "@/i18n/api-messages";

/** What a server offers when its features cannot be read: the defaults. */
const DEFAULT_FEATURES: FeaturesResponse = {
  signupMode: "invite",
  passwordlessLogin: false,
  socialProviders: [],
};

const initialState: State = {
  features: null,
  accountOrganizations: null,
  message: null,
  loading: false,
  authStatus: "idle",
  pendingMfa: null,
  pendingPasswordless: null,
  signup: null,
  tokens: null,
  error: null,
  organizationError: null,
  organizationSwitchingId: null,
  consentPrompt: null,
  consentError: null,
  consentSubmitting: false,
  stepUpChallenge: null,
  stepUpError: null,
  stepUpSubmitting: false,
  language: "en",
};

function isLoginMFAResponse(
  data: LoginResponse | LoginMFAResponse | null,
): data is LoginMFAResponse {
  return Boolean(data && "mfaRequired" in data && data.mfaRequired);
}

function failure(message: MessageReference): AuthActionResult {
  return {
    status: "error",
    message,
  };
}

function challengeFailure(message: MessageReference): ChallengeActionResult {
  return {
    status: "error",
    message,
  };
}

function messageFailure(
  message: MessageReference,
  linkError?: LinkError,
): MessageActionResult {
  return {
    status: "error",
    message,
    linkError,
  };
}

function signupLinkError(code?: string): LinkError {
  switch (code) {
    case "signup.invitation_expired":
      return "expired_invitation";
    case "signup.request_not_found":
    case "signup.invitation_not_found":
    case "signup.token_invalid":
      return "invalid_signup";
    default:
      return "unavailable";
  }
}

function organizationsFailure(
  message: MessageReference,
): OrganizationsLoadResult {
  return {
    status: "error",
    message,
  };
}

/** The app a completed flow continues on, when the server names one. */
function flowContinuation(
  data: MessageWithContinuation,
): FlowContinuation | undefined {
  if (!data.continueUrl || !data.clientName) return undefined;
  return { continueUrl: data.continueUrl, clientName: data.clientName };
}

export const store: StateCreator<State & Actions> = (set, get) => ({
  ...initialState,
  initializePreferences: () =>
    set({ language: initializePreferences().language }),
  setLanguage: (lang: "en" | "it") => {
    saveLanguage(lang);
    set({ language: lang });
    if (get().authStatus === "authenticated") {
      void services.auth.updateProfile(lang).catch(() => {
        // Saving the preference must not interrupt the local language change.
      });
    }
  },
  loadApiMessages: async (locale) => {
    const response = await services.auth.getApiMessages(
      locale ?? get().language,
    );
    if (!response.error && response.data) {
      registerApiMessageCatalog(response.data);
    }
  },
  loadFeatures: async () => {
    const response = await services.auth.getFeatures();
    set({
      features:
        !response.error && response.data ? response.data : DEFAULT_FEATURES,
    });
  },
  clearAuthError: () => set({ error: null, message: null }),
  login: async (credentials) => {
    set({
      loading: true,
      authStatus: "loading",
      message: null,
      error: null,
    });

    const response = await services.auth.login(credentials);

    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.loginFailed");
      set({
        loading: false,
        authStatus: "error",
        error: message,
        message: { type: "error", text: message },
      });
      return failure(message);
    }

    if (response.status === 202 || isLoginMFAResponse(response.data)) {
      if (!isLoginMFAResponse(response.data)) {
        const message = "feedback.mfaMissing";
        set({
          loading: false,
          authStatus: "error",
          error: message,
          message: { type: "error", text: message },
        });
        return failure(message);
      }

      set({
        loading: false,
        authStatus: "mfa_required",
        pendingMfa: response.data,
        error: null,
        message: {
          type: "info",
          text: "feedback.mfaRequired",
        },
      });
      storePendingMfa(response.data);
      return {
        status: "mfa_required",
        challenge: response.data,
      };
    }

    set({
      loading: false,
      authStatus: "authenticated",
      pendingMfa: null,
      pendingPasswordless: null,
      tokens: response.data,
      error: null,
      message: null,
    });
    clearPendingMfa();
    clearPendingPasswordless();
    return {
      status: "authenticated",
      tokens: response.data,
    };
  },
  resumeLoginMfa: (challengeId) => {
    if (challengeId === null) {
      if (!get().pendingMfa) set({ pendingMfa: getPendingMfa() });
      return;
    }

    // A provider callback replaces any older challenge in this tab.
    if (!/^[a-f0-9]{32}$/i.test(challengeId)) {
      clearPendingMfa();
      set({ pendingMfa: null });
      return;
    }
    const challenge = { challengeId, method: "email" } as const;
    storePendingMfa(challenge);
    set({ pendingMfa: challenge, authStatus: "mfa_required" });
  },
  verifyMFAChallenge: async (challengeId, code) => {
    set({
      loading: true,
      authStatus: "loading",
      message: null,
      error: null,
    });

    const response = await services.auth.verifyMFAChallenge(challengeId, code);

    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.mfaFailed");
      set({
        loading: false,
        authStatus: "error",
        error: message,
        message: { type: "error", text: message },
      });
      return failure(message);
    }

    set({
      loading: false,
      authStatus: "authenticated",
      pendingMfa: null,
      pendingPasswordless: null,
      tokens: response.data,
      error: null,
      message: null,
    });
    clearPendingMfa();
    return {
      status: "authenticated",
      tokens: response.data,
    };
  },
  requestPasswordlessLogin: async (email) => {
    set({
      loading: true,
      authStatus: "loading",
      message: null,
      error: null,
    });

    const response = await services.auth.passwordlessLogin(email);

    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.passwordlessFailed");
      set({
        loading: false,
        authStatus: "error",
        error: message,
        message: { type: "error", text: message },
      });
      return challengeFailure(message);
    }

    const pendingPasswordless = {
      ...response.data,
      email,
    };

    set({
      loading: false,
      authStatus: "idle",
      pendingPasswordless,
      error: null,
      message: {
        type: "info",
        text: "feedback.codeSent",
      },
    });
    storePendingPasswordless(pendingPasswordless);

    return {
      status: "challenge_sent",
      challenge: response.data,
    };
  },
  verifyPasswordlessLogin: async (challengeId, code) => {
    set({
      loading: true,
      authStatus: "loading",
      message: null,
      error: null,
    });

    const response = await services.auth.verifyPasswordlessLogin(
      challengeId,
      code,
    );

    if (response.error || !response.data) {
      const message = apiMessage(
        response,
        "feedback.passwordlessVerificationFailed",
      );
      set({
        loading: false,
        authStatus: "error",
        error: message,
        message: { type: "error", text: message },
      });
      return failure(message);
    }

    set({
      loading: false,
      authStatus: "authenticated",
      pendingMfa: null,
      pendingPasswordless: null,
      tokens: response.data,
      error: null,
      message: null,
    });
    clearPendingPasswordless();
    clearPendingMfa();

    return {
      status: "authenticated",
      tokens: response.data,
    };
  },
  forgotPassword: async (email, interactionId) => {
    set({
      loading: true,
      message: null,
      error: null,
    });

    const response = await services.auth.forgotPassword(email, interactionId);

    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.resetRequestFailed");
      set({
        loading: false,
        error: message,
        message: { type: "error", text: message },
      });
      return messageFailure(message);
    }

    const message = apiMessage(
      response.data,
      "feedback.resetRequested",
      "messages",
    );
    set({
      loading: false,
      error: null,
      message: { type: "success", text: message },
    });

    return {
      status: "success",
      message,
    };
  },
  requestSignup: async (email, interactionId) => {
    set({
      loading: true,
      message: null,
      error: null,
    });

    const response = await services.auth.requestSignup(
      email,
      get().language,
      interactionId,
    );

    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.signupRequestFailed");
      set({
        loading: false,
        error: message,
        message: { type: "error", text: message },
      });
      return messageFailure(message);
    }

    const message = apiMessage(
      response.data,
      "feedback.signupRequested",
      "messages",
    );
    set({
      loading: false,
      error: null,
      message: { type: "success", text: message },
    });

    return {
      status: "success",
      message,
    };
  },
  verifyPasswordReset: async (token) => {
    set({ message: null, error: null });
    if (!token) return { status: "error", reason: "invalid_reset" };

    const response = await services.auth.verifyPasswordReset(token);
    if (response.error) {
      return {
        status: "error",
        reason:
          response.code === "password.reset_request_invalid"
            ? "invalid_reset"
            : "unavailable",
      };
    }
    return { status: "success" };
  },
  changePassword: async (password, token) => {
    set({
      loading: true,
      message: null,
      error: null,
    });

    const response = await services.auth.changePassword(password, token);

    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.passwordChangeFailed");
      set({
        loading: false,
        error: message,
        message: { type: "error", text: message },
      });
      return messageFailure(
        message,
        response.code === "password.reset_request_invalid"
          ? "invalid_reset"
          : undefined,
      );
    }

    const message = apiMessage(
      response.data,
      "feedback.passwordChanged",
      "messages",
    );
    set({
      loading: false,
      error: null,
      message: { type: "success", text: message },
    });

    return {
      status: "success",
      message,
      continuation: flowContinuation(response.data),
    };
  },
  loadSignup: async (token) => {
    set({
      loading: true,
      message: null,
      error: null,
      signup: null,
    });

    const response = await services.auth.getSignup(token);

    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.signupVerificationFailed");
      set({
        loading: false,
        error: message,
        message: { type: "error", text: message },
        signup: null,
      });
      return { status: "error", reason: signupLinkError(response.code) };
    }

    set({
      loading: false,
      error: null,
      message: null,
      signup: response.data,
    });

    return {
      status: "success",
      signup: response.data,
    };
  },
  completeSignup: async (payload) => {
    set({
      loading: true,
      message: null,
      error: null,
    });

    const response = await services.auth.completeSignup(payload);

    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.signupFailed");
      set({
        loading: false,
        error: message,
        message: { type: "error", text: message },
      });
      const linkError = signupLinkError(response.code);
      return messageFailure(
        message,
        linkError === "unavailable" ? undefined : linkError,
      );
    }

    const message = apiMessage(
      response.data,
      "feedback.signupCompleted",
      "messages",
    );
    set({
      loading: false,
      error: null,
      message: { type: "success", text: message },
    });

    return {
      status: "success",
      message,
      continuation: flowContinuation(response.data),
    };
  },
  loadAccountOrganizations: async () => {
    set({
      accountOrganizations: null,
      organizationError: null,
    });

    const response = await services.auth.getOrganizations();
    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.organizationsFailed");
      set({ organizationError: message });
      return organizationsFailure(message);
    }

    set({
      accountOrganizations: response.data.organizations,
      organizationError: null,
    });
    return {
      status: "success",
      organizations: response.data.organizations,
    };
  },
  switchOrganization: async (orgId) => {
    set({
      organizationError: null,
      organizationSwitchingId: orgId,
    });

    const response = await services.auth.switchOrganization(orgId);
    if (response.error) {
      const message = apiMessage(response, "feedback.organizationSwitchFailed");
      set({
        organizationError: message,
        organizationSwitchingId: null,
      });
      return messageFailure(message);
    }

    set({
      organizationError: null,
      organizationSwitchingId: null,
    });
    return {
      status: "success",
      message: apiMessage(
        response,
        "feedback.organizationSelected",
        "messages",
      ),
    };
  },
  loadConsentPrompt: async (interactionId) => {
    set({ consentPrompt: null, consentError: null });

    const response = await services.auth.getConsentPrompt(interactionId);
    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.authorizationExpired");
      set({ consentError: message });
      return { status: "error", message };
    }

    set({ consentPrompt: response.data });
    return { status: "success", prompt: response.data };
  },
  decideConsent: async (interactionId, approve) => {
    set({ consentError: null, consentSubmitting: true });

    const response = await services.auth.decideConsent(interactionId, approve);
    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.consentFailed");
      set({ consentError: message, consentSubmitting: false });
      return { status: "error", message };
    }

    // Stays submitting: the page navigates away to redirectTo.
    return { status: "success", redirectTo: response.data.redirectTo };
  },
  startStepUp: async () => {
    set({ stepUpChallenge: null, stepUpError: null });

    const response =
      await services.auth.startSessionMfaChallenge(STEP_UP_PURPOSE);
    if (response.error || !response.data) {
      const message = apiMessage(response, "feedback.codeDeliveryFailed");
      set({ stepUpError: message });
      return { status: "error", message };
    }

    set({ stepUpChallenge: response.data });
    return { status: "success", challenge: response.data };
  },
  verifyStepUp: async (interactionId, code) => {
    const challenge = get().stepUpChallenge;
    if (!challenge) {
      const message = "feedback.codeRequired";
      set({ stepUpError: message });
      return { status: "error", message };
    }
    set({ stepUpError: null, stepUpSubmitting: true });

    const response = await services.auth.verifySessionMfaChallenge(
      challenge.challengeId,
      code,
    );
    if (response.error) {
      const message = apiMessage(response, "feedback.codeInvalid");
      set({ stepUpError: message, stepUpSubmitting: false });
      return { status: "error", message };
    }

    // The session now has a second factor: resume the parked authorization
    // request. Stays submitting while the page navigates away.
    const resume = `/oauth/authorize?interaction=${encodeURIComponent(interactionId)}`;
    return {
      status: "success",
      redirectTo: `${getAuthAppConfig().apiUrl}${resume}`,
    };
  },
});

/** MFA challenge purpose of the OpenID Connect step-up. */
const STEP_UP_PURPOSE = "authentication";

export default create(devtools(store));
