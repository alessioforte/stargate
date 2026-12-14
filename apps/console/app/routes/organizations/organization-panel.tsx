import { useEffect } from "react";
import { Stack, Textarea, TextInput } from "@mantine/core";
import { useForm } from "@mantine/form";
import { useTranslations } from "@/i18n";
import type {
  CreateOrganizationRequest,
  JsonValue,
  Organization,
  UpdateOrganizationRequest,
} from "@/services/types";
import { CodeBox, EntityPanel } from "@/components";
import type { EntityPanelTab } from "@/components";

interface FormValues {
  attrs: string;
  description: string;
  name: string;
}

interface Props {
  opened: boolean;
  organization: Organization | null;
  onClose: () => void;
  onCreate: (
    organization: CreateOrganizationRequest,
  ) => Promise<Organization | null>;
  onDelete: (id: string) => Promise<boolean>;
  onUpdate: (
    id: string,
    organization: UpdateOrganizationRequest,
  ) => Promise<Organization | null>;
}

function organizationToFormValues(
  organization: Organization | null,
): FormValues {
  return {
    name: organization?.name ?? "",
    description: organization?.description ?? "",
    attrs: JSON.stringify(organization?.attrs ?? {}, null, 2),
  };
}

const OrganizationPanel: React.FC<Props> = ({
  opened,
  organization,
  onClose,
  onCreate,
  onDelete,
  onUpdate,
}) => {
  const t = useTranslations();
  const form = useForm<FormValues>({
    initialValues: organizationToFormValues(organization),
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

  // The panel stays open across create and edit, so rebase the form every time
  // it opens or starts editing another entity. Otherwise a discarded draft
  // comes back on the next open.
  useEffect(() => {
    const values = organizationToFormValues(organization);
    form.setInitialValues(values);
    form.setValues(values);
    form.resetDirty();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opened, organization?.id]);

  const save = async (values: FormValues) => {
    const payload = {
      name: values.name.trim(),
      description: values.description.trim() || null,
      attrs: (JSON.parse(values.attrs) ?? {}) as JsonValue,
    };
    const saved = organization
      ? await onUpdate(organization.id, payload)
      : await onCreate(payload);

    if (!saved) return false;
    const savedValues = organizationToFormValues(saved);
    form.setInitialValues(savedValues);
    form.setValues(savedValues);
    form.resetDirty();
    return true;
  };

  const details: EntityPanelTab = {
    value: "details",
    label: t("details"),
    error: form.errors.name,
    content: (
      <Stack gap="md">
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
      title={organization?.name ?? t("newOrganization")}
      onClose={onClose}
      creating={!organization}
      dirty={form.isDirty()}
      tabs={[details, attributes]}
      primary={{
        label: t("save"),
        onClick: async () => {
          if (form.validate().hasErrors) return false;
          return save(form.values);
        },
      }}
      destructive={
        organization
          ? {
              label: t("deleteOrganization"),
              onClick: () => onDelete(organization.id),
              confirmation: {
                message: t("confirmDeleteOrganization", {
                  name: organization.name,
                }),
                word: "delete",
                confirmLabel: t("deleteOrganization"),
              },
            }
          : undefined
      }
    />
  );
};

export default OrganizationPanel;
