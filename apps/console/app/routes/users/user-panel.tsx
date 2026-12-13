import { useEffect, useState } from "react";
import { SegmentedControl, Stack, TextInput } from "@mantine/core";
import { useForm, type UseFormReturnType } from "@mantine/form";
import { CodeBox, EntityPanel } from "@/components";
import type { EntityPanelTab } from "@/components";
import { useTranslations } from "@/i18n";
import type {
  CreateUserInvitationRequest,
  CreateUserRequest,
  JsonValue,
  Organization,
  UpdateUserRequest,
  User,
} from "@/services/types";
import CreationFields, { type App } from "./creation-fields";
import { membershipRoleError } from "./membership-role";
import {
  attributesValues,
  createUserRequest,
  detailsValues,
  invitationRequest,
  parseAttrs,
  updateUserRequest,
  type AttributesValues,
  type CreationMode,
  type DetailsValues,
} from "./user-form";
import UserOrganizations from "./user-organizations";

interface Props {
  apps: App[];
  /** False with `SIGNUP_MODE=closed`: only password creation is offered. */
  invitationsEnabled: boolean;
  opened: boolean;
  organizations: Organization[];
  /** The user being edited, or `null` to create one. */
  user: User | null;
  onClose: () => void;
  onCreate: (user: CreateUserRequest) => Promise<User | null>;
  onDelete: (id: string) => Promise<boolean>;
  onInvite: (invitation: CreateUserInvitationRequest) => Promise<boolean>;
  onUpdate: (id: string, user: UpdateUserRequest) => Promise<User | null>;
  onUpdateAttrs: (id: string, attrs: JsonValue) => Promise<User | null>;
}

/** Makes `values` the form's new clean state. */
function rebase<Values extends object>(
  form: UseFormReturnType<Values>,
  values: Values,
) {
  form.setInitialValues(values);
  form.reset();
}

const UserPanel: React.FC<Props> = ({
  apps,
  invitationsEnabled,
  opened,
  organizations,
  user,
  onClose,
  onCreate,
  onDelete,
  onInvite,
  onUpdate,
  onUpdateAttrs,
}) => {
  const t = useTranslations();
  const [selectedMode, setSelectedMode] = useState<CreationMode>("password");
  const mode: CreationMode = invitationsEnabled ? selectedMode : "password";
  const withPassword = !user && mode === "password";

  const details = useForm<DetailsValues>({
    initialValues: detailsValues(user),
    validate: {
      // A new user's nickname defaults to the email.
      nickname: (value) =>
        !user || value.trim() ? null : t("nicknameRequired"),
      email: (value) => (value.trim() ? null : t("emailRequired")),
      password: (value) =>
        withPassword && !value ? t("passwordRequired") : null,
      confirmPassword: (value, values) =>
        withPassword && value !== values.password
          ? t("passwordMismatch")
          : null,
      role: (value, values) =>
        !user && values.organizationId
          ? (membershipRoleError(value, t) ?? null)
          : null,
    },
  });
  const attributes = useForm<AttributesValues>({
    initialValues: attributesValues(user),
    validate: {
      attrs: (value) => {
        try {
          JSON.parse(value);
          return null;
        } catch {
          return t("invalidJson");
        }
      },
    },
  });
  const dirty = details.isDirty() || attributes.isDirty();

  // One panel creates and edits: start clean on every opening and on every
  // change of user, so a discarded draft never comes back.
  useEffect(() => {
    rebase(details, detailsValues(user));
    rebase(attributes, attributesValues(user));
    setSelectedMode("password");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opened, user?.id]);

  const create = async () => {
    if (mode === "invitation") {
      return onInvite(invitationRequest(details.values, attributes.values));
    }
    const created = await onCreate(
      createUserRequest(details.values, attributes.values),
    );
    return created !== null;
  };

  // Profile and attributes are separate resources: each is sent only when it
  // changed, and stays marked as changed until the server has stored it.
  const update = async (current: User) => {
    if (details.isDirty()) {
      const saved = await onUpdate(
        current.id,
        updateUserRequest(current, details.values),
      );
      if (!saved) return false;
      rebase(details, detailsValues(saved));
    }
    if (attributes.isDirty()) {
      const saved = await onUpdateAttrs(
        current.id,
        parseAttrs(attributes.values),
      );
      if (!saved) return false;
      rebase(attributes, attributesValues(saved));
    }
    return true;
  };

  const detailsTab: EntityPanelTab = {
    value: "details",
    label: t("details"),
    error: Object.values(details.errors).find(Boolean),
    content: (
      <Stack gap="md">
        {!user && invitationsEnabled && (
          <SegmentedControl
            value={mode}
            onChange={(value) => {
              setSelectedMode(value as CreationMode);
              details.clearErrors();
            }}
            data={[
              { label: t("createWithPassword"), value: "password" },
              { label: t("sendRegistrationEmail"), value: "invitation" },
            ]}
          />
        )}
        <TextInput
          variant="filled"
          label={t("nickname")}
          {...details.getInputProps("nickname")}
        />
        <TextInput
          variant="filled"
          label={t("email")}
          {...details.getInputProps("email")}
        />
        <TextInput
          variant="filled"
          label={t("givenName")}
          {...details.getInputProps("givenName")}
        />
        <TextInput
          variant="filled"
          label={t("familyName")}
          {...details.getInputProps("familyName")}
        />
        {!user && (
          <CreationFields
            apps={apps}
            form={details}
            mode={mode}
            organizations={organizations}
          />
        )}
      </Stack>
    ),
  };

  const organizationsTabs: EntityPanelTab[] = user
    ? [
        {
          value: "organizations",
          label: t("organizations"),
          content: <UserOrganizations userId={user.id} />,
        },
      ]
    : [];

  const attributesTab: EntityPanelTab = {
    value: "attributes",
    label: t("attributes"),
    error: attributes.errors.attrs,
    flush: true,
    content: (
      <CodeBox
        value={attributes.values.attrs}
        onChange={(value) => attributes.setFieldValue("attrs", value)}
      />
    ),
  };

  return (
    <EntityPanel
      opened={opened}
      title={user?.email ?? t("newUser")}
      onClose={onClose}
      dirty={dirty}
      tabs={[detailsTab, ...organizationsTabs, attributesTab]}
      primary={{
        label: t("save"),
        disabled: user !== null && !dirty,
        onClick: async () => {
          const invalidDetails = details.validate().hasErrors;
          const invalidAttributes = attributes.validate().hasErrors;
          if (invalidDetails || invalidAttributes) return false;
          return user ? update(user) : create();
        },
      }}
      destructive={
        user
          ? {
              label: t("deleteUser"),
              onClick: () => onDelete(user.id),
              confirmation: {
                message: t("confirmDeleteUser", { email: user.email }),
                word: "delete",
                confirmLabel: t("deleteUser"),
              },
            }
          : undefined
      }
    />
  );
};

export default UserPanel;
