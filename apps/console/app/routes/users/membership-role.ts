import type { OptionsFilter } from "@mantine/core";

const MAX_MEMBERSHIP_ROLE_BYTES = 50;

export const MEMBERSHIP_ROLE_SUGGESTIONS = ["owner", "admin", "member"];

// Only three suggestions: always show them all, whatever the field holds.
export const membershipRoleFilter: OptionsFilter = ({ options }) => options;

type Translate = (
  key: string,
  values?: Record<string, string | number>,
) => string;

export function normalizeMembershipRole(role: string) {
  return role.trim();
}

export function membershipRoleError(
  role: string,
  t: Translate,
): string | undefined {
  const normalized = normalizeMembershipRole(role);
  if (!normalized) return t("roleRequired");
  if (new TextEncoder().encode(normalized).length > MAX_MEMBERSHIP_ROLE_BYTES) {
    return t("roleTooLong", { max: MAX_MEMBERSHIP_ROLE_BYTES });
  }
  return undefined;
}
