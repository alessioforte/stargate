import { useEffect, useState } from "react";
import { Badge, Stack, TagsInput, TextInput } from "@mantine/core";
import { useForm } from "@mantine/form";
import { EntityPanel } from "@/components";
import { useTranslations } from "@/i18n";
import { formatDate } from "@/lib/format-date";
import useStore from "@/store";
import type {
  AdminKey,
  AdminKeyPermission,
  CreateAdminKeyRequest,
  CreateAdminKeyResponse,
  UpdateAdminKeyRequest,
} from "@/services/types";
import AdminKeyPermissionsInput from "./permissions-input";
import { isAdminKeyPermission } from "./permissions";

interface Props {
  opened: boolean;
  adminKey: AdminKey | null;
  onClose: () => void;
  onCreate: (
    key: CreateAdminKeyRequest,
  ) => Promise<CreateAdminKeyResponse | null>;
  onUpdate: (
    id: string,
    key: UpdateAdminKeyRequest,
  ) => Promise<AdminKey | null>;
  onRevoke: (id: string) => Promise<boolean>;
}

function formValues(key: AdminKey | null) {
  return {
    label: key?.label ?? "",
    allowedListeners: key?.allowedListeners ?? [],
    permissions:
      key?.permissions.filter(isAdminKeyPermission) ??
      ([] as AdminKeyPermission[]),
  };
}

export default function AdminKeyPanel({
  opened,
  adminKey,
  onClose,
  onCreate,
  onUpdate,
  onRevoke,
}: Props) {
  const t = useTranslations();
  const language = useStore((state) => state.language);
  const [secret, setSecret] = useState<{
    adminKeyId: string;
    value: string;
  } | null>(null);
  const form = useForm({
    initialValues: formValues(adminKey),
    validate: {
      permissions: (value) => (value.length ? null : t("permissionsRequired")),
    },
  });

  useEffect(() => {
    const values = formValues(adminKey);
    form.setInitialValues(values);
    form.setValues(values);
    form.resetDirty();
    form.clearErrors();
    if (!opened) setSecret(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opened, adminKey?.id]);

  const save = async () => {
    if (form.validate().hasErrors) return false;
    const payload = {
      permissions: form.values.permissions,
      allowedListeners: form.values.allowedListeners.length
        ? form.values.allowedListeners
        : null,
    };
    if (adminKey) {
      const saved = await onUpdate(adminKey.id, payload);
      if (!saved) return false;
      const values = formValues(saved);
      form.setInitialValues(values);
      form.setValues(values);
      form.resetDirty();
    } else {
      const saved = await onCreate({
        ...payload,
        label: form.values.label.trim() || null,
      });
      if (!saved) return false;
      setSecret({ adminKeyId: saved.id, value: saved.apiKey });
      form.resetDirty();
    }
    return true;
  };

  const createdSecret =
    secret && adminKey?.id === secret.adminKeyId
      ? {
          label: t("apiKey"),
          value: secret.value,
          warning: t("adminKeyOneTimeWarning"),
        }
      : null;

  return (
    <EntityPanel
      opened={opened}
      onClose={onClose}
      title={
        createdSecret
          ? t("adminKeyCreated")
          : adminKey?.label || t(adminKey ? "adminKey" : "newAdminKey")
      }
      creating={!adminKey}
      dirty={form.isDirty()}
      primary={{ label: t("save"), onClick: save }}
      secret={createdSecret}
      destructive={
        adminKey && !adminKey.revoked
          ? {
              label: t("revoke"),
              onClick: () => onRevoke(adminKey.id),
              confirmation: { message: t("confirmRevokeAdminKey") },
            }
          : undefined
      }
      tabs={[
        {
          value: "details",
          label: t("details"),
          content: (
            <Stack>
              {adminKey && (
                <>
                  <Badge color={adminKey.revoked ? "red" : "teal"}>
                    {t(adminKey.revoked ? "revoked" : "active")}
                  </Badge>
                  <TextInput
                    readOnly
                    variant="filled"
                    label={t("id")}
                    value={adminKey.id}
                  />
                </>
              )}
              <TextInput
                readOnly={Boolean(adminKey)}
                variant="filled"
                label={t("label")}
                {...form.getInputProps("label")}
              />
              <TagsInput
                variant="filled"
                label={t("allowedListeners")}
                description={t("allowedListenersDescription")}
                disabled={adminKey?.revoked}
                {...form.getInputProps("allowedListeners")}
              />
              {adminKey && (
                <>
                  <TextInput
                    readOnly
                    variant="filled"
                    label={t("createdAt")}
                    value={formatDate(adminKey.createdAt, null, language)}
                  />
                  <TextInput
                    readOnly
                    variant="filled"
                    label={t("updatedAt")}
                    value={formatDate(adminKey.updatedAt, null, language)}
                  />
                </>
              )}
            </Stack>
          ),
        },
        {
          value: "permissions",
          label: t("permissions"),
          error: form.errors.permissions,
          content: (
            <AdminKeyPermissionsInput
              disabled={adminKey?.revoked}
              value={form.values.permissions}
              error={form.errors.permissions}
              onChange={(permissions) =>
                form.setFieldValue("permissions", permissions)
              }
            />
          ),
        },
      ]}
    />
  );
}
