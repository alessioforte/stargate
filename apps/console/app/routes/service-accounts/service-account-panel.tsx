import { useEffect } from "react";
import { Select, Stack, Textarea, TextInput } from "@mantine/core";
import { useForm } from "@mantine/form";
import { CodeBox, EntityPanel } from "@/components";
import type { EntityPanelTab } from "@/components";
import { useTranslations } from "@/i18n";
import { organizationOptions } from "@/lib/organization-options";
import { formatDate } from "@/lib/format-date";
import useStore from "@/store";
import type {
  CreateServiceAccountRequest,
  JsonValue,
  Organization,
  ServiceAccount,
  UpdateServiceAccountRequest,
} from "@/services/types";

interface Props {
  opened: boolean;
  serviceAccount: ServiceAccount | null;
  organizations: Organization[];
  onClose: () => void;
  onCreate: (
    account: CreateServiceAccountRequest,
  ) => Promise<ServiceAccount | null>;
  onUpdate: (
    id: string,
    account: UpdateServiceAccountRequest,
  ) => Promise<ServiceAccount | null>;
  onDelete: (id: string) => Promise<boolean>;
}

interface FormValues {
  attrs: string;
  description: string;
  name: string;
  orgId: string;
}

function formValues(account: ServiceAccount | null): FormValues {
  return {
    name: account?.name ?? "",
    description: account?.description ?? "",
    orgId: account?.orgId ?? "",
    attrs: JSON.stringify(account?.attrs ?? {}, null, 2),
  };
}

export default function ServiceAccountPanel({
  opened,
  serviceAccount,
  organizations,
  onClose,
  onCreate,
  onUpdate,
  onDelete,
}: Props) {
  const t = useTranslations();
  const language = useStore((state) => state.language);
  const form = useForm<FormValues>({
    initialValues: formValues(serviceAccount),
    validate: {
      name: (value) => (value.trim() ? null : t("nameRequired")),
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

  useEffect(() => {
    const values = formValues(serviceAccount);
    form.setInitialValues(values);
    form.setValues(values);
    form.resetDirty();
    form.clearErrors();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opened, serviceAccount?.id]);

  const save = async () => {
    if (form.validate().hasErrors) return false;
    const payload = {
      name: form.values.name.trim(),
      description: form.values.description.trim() || null,
      attrs: (JSON.parse(form.values.attrs) ?? {}) as JsonValue,
    };
    const saved = serviceAccount
      ? await onUpdate(serviceAccount.id, payload)
      : await onCreate({ ...payload, orgId: form.values.orgId || null });
    if (!saved) return false;
    const values = formValues(saved);
    form.setInitialValues(values);
    form.setValues(values);
    form.resetDirty();
    return true;
  };

  const details: EntityPanelTab = {
    value: "details",
    label: t("details"),
    error: form.errors.name,
    content: (
      <Stack gap="md">
        {serviceAccount && (
          <TextInput
            readOnly
            variant="filled"
            label={t("id")}
            value={serviceAccount.id}
          />
        )}
        <TextInput
          variant="filled"
          label={t("name")}
          {...form.getInputProps("name")}
        />
        <Textarea
          autosize
          minRows={3}
          variant="filled"
          label={t("description")}
          {...form.getInputProps("description")}
        />
        <Select
          searchable
          clearable
          disabled={Boolean(serviceAccount)}
          variant="filled"
          label={t("organization")}
          placeholder={t("selectOrganization")}
          data={organizationOptions(organizations, form.values.orgId)}
          value={form.values.orgId || null}
          onChange={(value) => form.setFieldValue("orgId", value ?? "")}
        />
        {serviceAccount && (
          <>
            <TextInput
              readOnly
              variant="filled"
              label={t("createdAt")}
              value={formatDate(serviceAccount.createdAt, null, language)}
            />
            <TextInput
              readOnly
              variant="filled"
              label={t("updatedAt")}
              value={formatDate(serviceAccount.updatedAt, null, language)}
            />
          </>
        )}
      </Stack>
    ),
  };

  const attributes: EntityPanelTab = {
    value: "attributes",
    label: t("attributes"),
    error: form.errors.attrs,
    flush: true,
    content: (
      <CodeBox
        value={form.values.attrs}
        onChange={(value) => form.setFieldValue("attrs", value)}
      />
    ),
  };

  return (
    <EntityPanel
      opened={opened}
      title={serviceAccount?.name ?? t("newServiceAccount")}
      onClose={onClose}
      creating={!serviceAccount}
      dirty={form.isDirty()}
      tabs={[details, attributes]}
      primary={{ label: t("save"), onClick: save }}
      destructive={
        serviceAccount
          ? {
              label: t("deleteServiceAccount"),
              onClick: () => onDelete(serviceAccount.id),
              confirmation: {
                message: t("confirmDeleteServiceAccount"),
                word: "delete",
              },
            }
          : undefined
      }
    />
  );
}
