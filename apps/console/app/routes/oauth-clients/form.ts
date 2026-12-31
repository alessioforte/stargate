import {
  OAuthGrantType,
  OAuthResponseType,
  OAuthTokenEndpointAuthMethod,
  type CreateOAuthClientRequest,
  type JsonValue,
  type OAuthClient,
  type OAuthGrantType as OAuthGrantTypeValue,
  type OAuthResponseType as OAuthResponseTypeValue,
  type OAuthTokenEndpointAuthMethod as OAuthTokenEndpointAuthMethodValue,
  type UpdateOAuthClientRequest,
} from "@/services/types";

type Translate = (key: string) => string;

export interface OAuthClientFormValues {
  clientId: string;
  name: string;
  description: string;
  tokenEndpointAuthMethod: OAuthTokenEndpointAuthMethodValue;
  grantTypes: OAuthGrantTypeValue[];
  responseTypes: OAuthResponseTypeValue[];
  redirectUris: string[];
  postLogoutRedirectUris: string[];
  backchannelLogoutUri: string;
  backchannelLogoutSessionRequired: boolean;
  initiateLoginUri: string;
  /** JWK Set as JSON text (`private_key_jwt`). */
  jwks: string;
  jwksUri: string;
  scopes: string[];
  audiences: string[];
  skipConsent: boolean;
  attrs: string;
}

export const emptyOAuthClientFormValues: OAuthClientFormValues = {
  clientId: "",
  name: "",
  description: "",
  tokenEndpointAuthMethod: OAuthTokenEndpointAuthMethod.ClientSecretBasic,
  grantTypes: [],
  responseTypes: [],
  redirectUris: [],
  postLogoutRedirectUris: [],
  backchannelLogoutUri: "",
  backchannelLogoutSessionRequired: false,
  initiateLoginUri: "",
  jwks: "",
  jwksUri: "",
  scopes: [],
  audiences: [],
  skipConsent: false,
  attrs: "{}",
};

/** `attrs.skip_consent` from the JSON editor, or `null` while it is invalid. */
export function skipConsentFromAttrs(attrs: string): boolean | null {
  try {
    const parsed = JSON.parse(attrs) as unknown;
    return (
      typeof parsed === "object" &&
      parsed !== null &&
      !Array.isArray(parsed) &&
      (parsed as Record<string, unknown>).skip_consent === true
    );
  } catch {
    return null;
  }
}

/** Keeps the details switch and the attributes JSON in sync. */
export function attrsWithSkipConsent(attrs: string, skipConsent: boolean) {
  let parsed: unknown;
  try {
    parsed = JSON.parse(attrs);
  } catch {
    return attrs;
  }
  const current =
    typeof parsed === "object" && parsed !== null && !Array.isArray(parsed)
      ? (parsed as Record<string, JsonValue>)
      : {};
  const next = { ...current };
  if (skipConsent) {
    next.skip_consent = true;
  } else {
    delete next.skip_consent;
  }
  return JSON.stringify(next, null, 2);
}

function cleanList(values: string[]) {
  return values.map((value) => value.trim()).filter(Boolean);
}

function optionalString(value: string) {
  return value.trim() || null;
}

/** Client keys are sent only for `private_key_jwt` clients. */
function clientKeys(values: OAuthClientFormValues) {
  if (
    values.tokenEndpointAuthMethod !==
    OAuthTokenEndpointAuthMethod.PrivateKeyJwt
  ) {
    return { jwks: null, jwksUri: null };
  }
  const jwks = values.jwks.trim();
  return {
    jwks: jwks ? (JSON.parse(jwks) as JsonValue) : null,
    jwksUri: optionalString(values.jwksUri),
  };
}

export function oauthClientToFormValues(
  oauthClient?: OAuthClient | null,
): OAuthClientFormValues {
  if (!oauthClient) return emptyOAuthClientFormValues;

  const attrs = JSON.stringify(oauthClient.attrs ?? {}, null, 2);
  return {
    clientId: oauthClient.clientId,
    name: oauthClient.name,
    description: oauthClient.description ?? "",
    tokenEndpointAuthMethod: oauthClient.tokenEndpointAuthMethod,
    grantTypes: oauthClient.grantTypes,
    responseTypes: oauthClient.responseTypes,
    redirectUris: oauthClient.redirectUris,
    postLogoutRedirectUris: oauthClient.postLogoutRedirectUris,
    backchannelLogoutUri: oauthClient.backchannelLogoutUri ?? "",
    backchannelLogoutSessionRequired:
      oauthClient.backchannelLogoutSessionRequired,
    initiateLoginUri: oauthClient.initiateLoginUri ?? "",
    jwks: oauthClient.jwks ? JSON.stringify(oauthClient.jwks, null, 2) : "",
    jwksUri: oauthClient.jwksUri ?? "",
    scopes: oauthClient.scopes,
    audiences: oauthClient.audiences,
    skipConsent: skipConsentFromAttrs(attrs) === true,
    attrs,
  };
}

export function validateOAuthClientForm(t: Translate) {
  return (values: OAuthClientFormValues) => {
    const errors: Record<string, string> = {};
    const grants = new Set(values.grantTypes);
    const responses = new Set(values.responseTypes);

    if (!values.name.trim()) {
      errors.name = t("nameRequired");
    }

    if (values.grantTypes.length === 0) {
      errors.grantTypes = t("grantTypesRequired");
    }

    if (
      grants.has(OAuthGrantType.ClientCredentials) &&
      values.tokenEndpointAuthMethod === OAuthTokenEndpointAuthMethod.None
    ) {
      errors.tokenEndpointAuthMethod = t(
        "clientCredentialsRequiresConfidentialClient",
      );
    }

    if (grants.has(OAuthGrantType.AuthorizationCode)) {
      if (!responses.has(OAuthResponseType.Code)) {
        errors.responseTypes = t("authorizationCodeRequiresCodeResponseType");
      }

      if (cleanList(values.redirectUris).length === 0) {
        errors.redirectUris = t("authorizationCodeRequiresRedirectUri");
      }
    }

    if (
      responses.has(OAuthResponseType.Code) &&
      !grants.has(OAuthGrantType.AuthorizationCode)
    ) {
      errors.responseTypes = t("codeResponseTypeRequiresAuthorizationCode");
    }

    if (
      grants.has(OAuthGrantType.RefreshToken) &&
      !grants.has(OAuthGrantType.AuthorizationCode)
    ) {
      errors.grantTypes = t("refreshTokenRequiresAuthorizationCode");
    }

    if (
      cleanList(values.scopes).includes("offline_access") &&
      !grants.has(OAuthGrantType.RefreshToken)
    ) {
      errors.scopes = t("offlineAccessRequiresRefreshToken");
    }

    try {
      JSON.parse(values.attrs);
    } catch {
      errors.attrs = t("invalidJson");
    }

    if (
      values.tokenEndpointAuthMethod ===
      OAuthTokenEndpointAuthMethod.PrivateKeyJwt
    ) {
      const jwks = values.jwks.trim();
      const jwksUri = values.jwksUri.trim();
      if (Boolean(jwks) === Boolean(jwksUri)) {
        errors.jwks = t("jwksOrJwksUriRequired");
      } else if (jwks) {
        try {
          JSON.parse(jwks);
        } catch {
          errors.jwks = t("invalidJson");
        }
      }
    }

    return errors;
  };
}

export function toCreateOAuthClientRequest(
  values: OAuthClientFormValues,
): CreateOAuthClientRequest {
  return {
    clientId: optionalString(values.clientId),
    name: values.name.trim(),
    description: optionalString(values.description),
    tokenEndpointAuthMethod: values.tokenEndpointAuthMethod,
    grantTypes: values.grantTypes,
    responseTypes: values.responseTypes,
    redirectUris: cleanList(values.redirectUris),
    postLogoutRedirectUris: cleanList(values.postLogoutRedirectUris),
    backchannelLogoutUri: optionalString(values.backchannelLogoutUri),
    backchannelLogoutSessionRequired: values.backchannelLogoutSessionRequired,
    initiateLoginUri: optionalString(values.initiateLoginUri),
    ...clientKeys(values),
    scopes: cleanList(values.scopes),
    audiences: cleanList(values.audiences),
    attrs: JSON.parse(values.attrs) ?? {},
  };
}

export function toUpdateOAuthClientRequest(
  values: OAuthClientFormValues,
): UpdateOAuthClientRequest {
  return {
    name: values.name.trim(),
    description: optionalString(values.description),
    tokenEndpointAuthMethod: values.tokenEndpointAuthMethod,
    grantTypes: values.grantTypes,
    responseTypes: values.responseTypes,
    redirectUris: cleanList(values.redirectUris),
    postLogoutRedirectUris: cleanList(values.postLogoutRedirectUris),
    backchannelLogoutUri: optionalString(values.backchannelLogoutUri),
    backchannelLogoutSessionRequired: values.backchannelLogoutSessionRequired,
    initiateLoginUri: optionalString(values.initiateLoginUri),
    ...clientKeys(values),
    scopes: cleanList(values.scopes),
    audiences: cleanList(values.audiences),
    attrs: JSON.parse(values.attrs) ?? {},
  };
}
