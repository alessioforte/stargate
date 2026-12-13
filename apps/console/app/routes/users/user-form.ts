import type {
  CreateUserInvitationRequest,
  CreateUserRequest,
  JsonValue,
  UpdateUserRequest,
  User,
} from "@/services/types";
import { normalizeMembershipRole } from "./membership-role";

export type CreationMode = "password" | "invitation";

/** The Details tab. Fields after `familyName` exist only while creating. */
export interface DetailsValues {
  nickname: string;
  email: string;
  givenName: string;
  familyName: string;
  phoneNumber: string;
  picture: string;
  locale: string;
  clientId: string;
  targetLinkUri: string;
  password: string;
  confirmPassword: string;
  organizationId: string;
  role: string;
}

export interface AttributesValues {
  attrs: string;
}

export function detailsValues(user: User | null): DetailsValues {
  return {
    nickname: user?.nickname ?? "",
    email: user?.email ?? "",
    givenName: user?.givenName ?? "",
    familyName: user?.familyName ?? "",
    phoneNumber: "",
    picture: "",
    locale: "",
    clientId: "",
    targetLinkUri: "",
    password: "",
    confirmPassword: "",
    organizationId: "",
    role: "member",
  };
}

export function attributesValues(user: User | null): AttributesValues {
  return { attrs: JSON.stringify(user?.attrs ?? {}, null, 2) };
}

export function parseAttrs({ attrs }: AttributesValues): JsonValue {
  return (JSON.parse(attrs) ?? {}) as JsonValue;
}

/** What both ways of creating a user send. */
function newProfile(values: DetailsValues, attributes: AttributesValues) {
  const organizationId = values.organizationId.trim();
  return {
    nickname: values.nickname.trim() || null,
    email: values.email.trim(),
    givenName: values.givenName.trim() || null,
    familyName: values.familyName.trim() || null,
    phoneNumber: values.phoneNumber.trim() || null,
    picture: values.picture.trim() || null,
    attrs: parseAttrs(attributes),
    membership: organizationId
      ? { organizationId, role: normalizeMembershipRole(values.role) }
      : undefined,
  };
}

export function createUserRequest(
  values: DetailsValues,
  attributes: AttributesValues,
): CreateUserRequest {
  return { ...newProfile(values, attributes), password: values.password };
}

export function invitationRequest(
  values: DetailsValues,
  attributes: AttributesValues,
): CreateUserInvitationRequest {
  const invitation: CreateUserInvitationRequest = {
    ...newProfile(values, attributes),
    locale: values.locale || null,
  };
  // Without an app the request carries no client fields at all.
  if (values.clientId) {
    invitation.clientId = values.clientId;
    const targetLinkUri = values.targetLinkUri.trim();
    if (targetLinkUri) invitation.targetLinkUri = targetLinkUri;
  }
  return invitation;
}

/** `PUT` replaces the profile: what this form does not edit goes back as is. */
export function updateUserRequest(
  user: User,
  values: DetailsValues,
): UpdateUserRequest {
  return {
    nickname: values.nickname.trim(),
    email: values.email.trim(),
    givenName: values.givenName.trim() || null,
    familyName: values.familyName.trim() || null,
    phoneNumber: user.phoneNumber ?? null,
    picture: user.picture ?? null,
  };
}
