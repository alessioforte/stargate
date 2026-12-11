import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ActionIcon,
  Autocomplete,
  Badge,
  Group,
  Loader,
  Stack,
  Text,
  Tooltip,
} from "@mantine/core";
import {
  AiOutlineCheck,
  AiOutlineClose,
  AiOutlineDelete,
  AiOutlinePlus,
} from "react-icons/ai";
import { FiEdit2 } from "react-icons/fi";
import { useTranslations } from "@/i18n";
import useStore from "@/store";
import { AsyncSearchSelect } from "@/components";
import type { AsyncSearchSelectOption } from "@/components/async-search-select/async-search-select";
import {
  MEMBERSHIP_ROLE_SUGGESTIONS,
  membershipRoleError,
  membershipRoleFilter,
  normalizeMembershipRole,
} from "./membership-role";

const DEFAULT_ROLE = "member";

type RoleField = "add" | "edit";

interface RoleError {
  field: RoleField;
  message: string;
}

interface InlineEditorProps {
  disabled: boolean;
  onSave: () => void;
  onCancel: () => void;
  children: React.ReactNode;
}

function InlineEditor({
  disabled,
  onSave,
  onCancel,
  children,
}: InlineEditorProps) {
  return (
    <Group gap="xs" wrap="nowrap" align="flex-end">
      {children}
      <Group gap={5}>
        <ActionIcon color="gray" onClick={onCancel}>
          <AiOutlineClose />
        </ActionIcon>
        <ActionIcon color="green" disabled={disabled} onClick={onSave}>
          <AiOutlineCheck />
        </ActionIcon>
      </Group>
    </Group>
  );
}

interface Props {
  userId: string;
}

const UserOrganizations: React.FC<Props> = ({ userId }) => {
  const t = useTranslations();
  const {
    userOrganizations,
    getUserOrganizations,
    upsertUserOrganization,
    removeUserOrganization,
    searchOrganizationOptions,
  } = useStore();
  const [newOrgId, setNewOrgId] = useState<string | null>(null);
  const [newRole, setNewRole] = useState<string>(DEFAULT_ROLE);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editingRole, setEditingRole] = useState<string>("");
  const [roleError, setRoleError] = useState<RoleError | null>(null);
  const [isAdding, setIsAdding] = useState(false);

  const memberships = useMemo(
    () =>
      userOrganizations.meta === userId ? (userOrganizations.data ?? []) : null,
    [userId, userOrganizations.data, userOrganizations.meta],
  );
  const saving = userOrganizations.isLoading();

  useEffect(() => {
    void getUserOrganizations(userId);
  }, [getUserOrganizations, userId]);

  const upsertMembership = async (orgId: string, role: string) => {
    return upsertUserOrganization(userId, orgId, normalizeMembershipRole(role));
  };

  const handleAdd = async () => {
    if (!newOrgId) return false;
    const error = membershipRoleError(newRole, t);
    if (error) {
      setRoleError({ field: "add", message: error });
      return false;
    }
    if (await upsertMembership(newOrgId, newRole)) {
      setNewOrgId(null);
      setNewRole(DEFAULT_ROLE);
      setRoleError(null);
      return true;
    }
    return false;
  };

  const handleRemove = async (orgId: string) => {
    // Removal also revokes the user's org-bound API keys and kills their
    // sessions acting in this org.
    await removeUserOrganization(userId, orgId);
  };

  const fetchOrganizations = useCallback(
    (query: string): Promise<AsyncSearchSelectOption[]> =>
      searchOrganizationOptions(
        query,
        (memberships ?? []).map((membership) => membership.id),
      ),
    [memberships, searchOrganizationOptions],
  );

  return (
    <Stack p="sm" gap="sm">
      <Group justify="space-between" align="center">
        <Text size="sm" fw={700}>
          {t("organizations")}
        </Text>
        <ActionIcon
          onClick={() => {
            setIsAdding((v) => !v);
            setRoleError(null);
          }}
        >
          <AiOutlinePlus />
        </ActionIcon>
      </Group>

      {memberships === null ? (
        <Group justify="center" p="sm">
          <Loader size="sm" />
        </Group>
      ) : memberships.length === 0 ? (
        <Text size="sm" c="dimmed">
          {t("noOrganizations")}
        </Text>
      ) : (
        <Stack gap="xs">
          {memberships.map((membership) => (
            <Group
              key={membership.id}
              justify="space-between"
              align="center"
              wrap="nowrap"
            >
              <Stack gap={0} style={{ flex: 1, minWidth: 0 }}>
                <Text size="sm" truncate>
                  {membership.name}
                </Text>
                <Text size="xs" c="dimmed">
                  {t("memberSince")}{" "}
                  {new Date(membership.memberSince).toLocaleDateString()}
                </Text>
              </Stack>
              {editingId === membership.id && (
                <InlineEditor
                  disabled={saving}
                  onSave={async () => {
                    const error = membershipRoleError(editingRole, t);
                    if (error) {
                      setRoleError({ field: "edit", message: error });
                      return;
                    }
                    if (
                      normalizeMembershipRole(editingRole) !== membership.role
                    ) {
                      if (
                        !(await upsertMembership(membership.id, editingRole))
                      ) {
                        return;
                      }
                    }
                    setEditingId(null);
                    setRoleError(null);
                  }}
                  onCancel={() => {
                    setEditingId(null);
                    setRoleError(null);
                  }}
                >
                  <Autocomplete
                    size="xs"
                    w={140}
                    variant="filled"
                    disabled={saving}
                    data={MEMBERSHIP_ROLE_SUGGESTIONS}
                    filter={membershipRoleFilter}
                    value={editingRole}
                    error={
                      roleError?.field === "edit"
                        ? roleError.message
                        : undefined
                    }
                    onChange={(role) => {
                      setEditingRole(role);
                      setRoleError(null);
                    }}
                  />
                </InlineEditor>
              )}
              {editingId !== membership.id && (
                <>
                  <Badge color="teal" size="lg">
                    {membership.role}
                  </Badge>
                  <Group gap={5}>
                    <ActionIcon
                      variant="light"
                      color="blue"
                      disabled={saving}
                      onClick={() => {
                        setEditingId(membership.id);
                        setEditingRole(membership.role);
                        setRoleError(null);
                      }}
                    >
                      <FiEdit2 />
                    </ActionIcon>
                    <Tooltip
                      label={t("removeFromOrganization")}
                      position="left"
                    >
                      <ActionIcon
                        color="red"
                        variant="light"
                        disabled={saving}
                        onClick={() => handleRemove(membership.id)}
                      >
                        <AiOutlineDelete />
                      </ActionIcon>
                    </Tooltip>
                  </Group>
                </>
              )}
            </Group>
          ))}
        </Stack>
      )}

      {isAdding && (
        <InlineEditor
          disabled={saving || !newOrgId}
          onSave={async () => {
            if (await handleAdd()) {
              setIsAdding(false);
            }
          }}
          onCancel={() => {
            setNewOrgId(null);
            setNewRole(DEFAULT_ROLE);
            setRoleError(null);
            setIsAdding(false);
          }}
        >
          <div style={{ flex: 1 }}>
            <AsyncSearchSelect
              size="xs"
              label={t("organization")}
              placeholder={t("selectOrganization")}
              fetchFn={fetchOrganizations}
              value={newOrgId}
              onChange={setNewOrgId}
            />
          </div>
          <Autocomplete
            size="xs"
            w={140}
            variant="filled"
            label={t("role")}
            data={MEMBERSHIP_ROLE_SUGGESTIONS}
            filter={membershipRoleFilter}
            value={newRole}
            error={roleError?.field === "add" ? roleError.message : undefined}
            onChange={(role) => {
              setNewRole(role);
              setRoleError(null);
            }}
          />
        </InlineEditor>
      )}
    </Stack>
  );
};

export default UserOrganizations;
