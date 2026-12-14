import { useEffect, useState } from "react";
import {
  Badge,
  SegmentedControl,
  Select,
  Stack,
  TextInput,
} from "@mantine/core";
import { useForm } from "@mantine/form";
import {
  AsyncSearchSelect,
  type AsyncSearchSelectOption,
  CodeBox,
  EntityPanel,
} from "@/components";
import { useTranslations } from "@/i18n";
import { formatDate } from "@/lib/format-date";
import useStore from "@/store";
import type {
  ApiKey,
  ApiKeyOwnerType,
  CreateApiKeyRequest,
  CreateApiKeyResponse,
  JsonValue,
} from "@/services/types";

interface Props {
  opened: boolean;
  apiKey: ApiKey | null;
  onClose: () => void;
  onCreate: (key: CreateApiKeyRequest) => Promise<CreateApiKeyResponse | null>;
  onUpdate: (id: string, attrs: JsonValue) => Promise<ApiKey | null>;
  onRevoke: (id: string) => Promise<boolean>;
  onDelete: (id: string) => Promise<boolean>;
}

function formValues(key: ApiKey | null) {
  return {
    label: key?.label ?? "",
    attrs: JSON.stringify(key?.attrs ?? {}, null, 2),
    ownerType: "user" as ApiKeyOwnerType,
    owner: null as AsyncSearchSelectOption | null,
    orgId: "",
  };
}

export default function ApiKeyPanel({
  opened,
  apiKey,
  onClose,
  onCreate,
  onUpdate,
  onRevoke,
  onDelete,
}: Props) {
  const t = useTranslations();
  const language = useStore((state) => state.language);
  const searchUserOptions = useStore((state) => state.searchUserOptions);
  const searchServiceAccountOptions = useStore(
    (state) => state.searchServiceAccountOptions,
  );
  const getUserOrganizationOptions = useStore(
    (state) => state.getUserOrganizationOptions,
  );
  const [secret, setSecret] = useState<{
    apiKeyId: string;
    value: string;
  } | null>(null);
  const [userOrgOptions, setUserOrgOptions] = useState<
    AsyncSearchSelectOption[]
  >([]);
  const form = useForm({
    initialValues: formValues(apiKey),
    validate: {
      label: (value) => (value.trim() ? null : t("labelRequired")),
      owner: (value) => (apiKey || value ? null : t("ownerRequired")),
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
    const values = formValues(apiKey);
    form.setInitialValues(values);
    form.setValues(values);
    form.resetDirty();
    form.clearErrors();
    if (!opened) setSecret(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opened, apiKey?.id]);

  const { owner, ownerType } = form.values;
  const ownerId = owner?.value;
  useEffect(() => {
    setUserOrgOptions([]);
    if (!opened || apiKey || ownerType !== "user" || !ownerId) return;
    let cancelled = false;
    getUserOrganizationOptions(ownerId).then((options) => {
      if (!cancelled) setUserOrgOptions(options);
    });
    return () => {
      cancelled = true;
    };
  }, [opened, apiKey, getUserOrganizationOptions, ownerId, ownerType]);

  const save = async () => {
    if (form.validate().hasErrors) return false;
    const attrs = (JSON.parse(form.values.attrs) ?? {}) as JsonValue;
    if (apiKey) {
      const saved = await onUpdate(apiKey.id, attrs);
      if (!saved) return false;
      const values = formValues(saved);
      form.setInitialValues(values);
      form.setValues(values);
      form.resetDirty();
    } else {
      const values = form.values;
      const saved = await onCreate({
        label: values.label.trim(),
        attrs,
        userId: values.ownerType === "user" ? ownerId : null,
        serviceAccountId:
          values.ownerType === "service_account" ? ownerId : null,
        orgId:
          values.ownerType === "user" && values.orgId ? values.orgId : null,
      });
      if (!saved) return false;
      setSecret({ apiKeyId: saved.id, value: saved.apiKey });
      form.resetDirty();
    }
    return true;
  };

  const createdSecret =
    secret && apiKey?.id === secret.apiKeyId
      ? {
          label: t("apiKey"),
          value: secret.value,
          warning: t("apiKeyOneTimeWarning"),
        }
      : null;
  const ownerTypeLabel = t(ownerType === "user" ? "user" : "serviceAccount");
  const setOwner = (option: AsyncSearchSelectOption | null) => {
    form.setFieldValue("owner", option);
    form.setFieldValue("orgId", "");
  };

  return (
    <EntityPanel
      opened={opened}
      onClose={onClose}
      title={
        createdSecret ? t("apiKeyCreated") : (apiKey?.label ?? t("newApiKey"))
      }
      creating={!apiKey}
      dirty={form.isDirty()}
      primary={{ label: t("save"), onClick: save }}
      secret={createdSecret}
      destructive={
        apiKey
          ? {
              label: t("deleteApiKey"),
              onClick: () => onDelete(apiKey.id),
              confirmation: {
                message: t("confirmDeleteApiKey"),
                word: "delete",
              },
            }
          : undefined
      }
      secondaryDestructive={
        apiKey && !apiKey.revoked
          ? {
              label: t("revoke"),
              onClick: () => onRevoke(apiKey.id),
              confirmation: { message: t("confirmRevokeApiKey") },
            }
          : undefined
      }
      tabs={[
        {
          value: "details",
          label: t("details"),
          error: form.errors.label || form.errors.owner,
          content: (
            <Stack>
              {apiKey ? (
                <>
                  <Badge color={apiKey.revoked ? "red" : "teal"}>
                    {t(apiKey.revoked ? "revoked" : "active")}
                  </Badge>
                  <TextInput
                    readOnly
                    variant="filled"
                    label={t("id")}
                    value={apiKey.id}
                  />
                </>
              ) : (
                <>
                  <SegmentedControl
                    aria-label={t("ownerType")}
                    value={ownerType}
                    onChange={(value) => {
                      setOwner(null);
                      form.setFieldValue("ownerType", value as ApiKeyOwnerType);
                    }}
                    data={[
                      { value: "user", label: t("user") },
                      { value: "service_account", label: t("serviceAccount") },
                    ]}
                  />
                  <AsyncSearchSelect
                    key={ownerType}
                    label={ownerTypeLabel}
                    placeholder={t(
                      ownerType === "user"
                        ? "selectUser"
                        : "selectServiceAccount",
                    )}
                    fetchFn={
                      ownerType === "user"
                        ? searchUserOptions
                        : searchServiceAccountOptions
                    }
                    value={owner}
                    error={form.errors.owner}
                    onChange={setOwner}
                  />
                  {ownerType === "user" &&
                    ownerId &&
                    userOrgOptions.length > 0 && (
                      <Select
                        clearable
                        variant="filled"
                        label={t("organizationOptional")}
                        description={t("orgBindingHint")}
                        placeholder={t("selectOrganization")}
                        data={userOrgOptions}
                        value={form.values.orgId || null}
                        onChange={(value) =>
                          form.setFieldValue("orgId", value ?? "")
                        }
                      />
                    )}
                </>
              )}
              <TextInput
                readOnly={Boolean(apiKey)}
                variant="filled"
                label={t("label")}
                {...form.getInputProps("label")}
              />
              {apiKey && (
                <>
                  <TextInput
                    readOnly
                    variant="filled"
                    label={t("createdAt")}
                    value={formatDate(apiKey.createdAt, null, language)}
                  />
                  <TextInput
                    readOnly
                    variant="filled"
                    label={t("updatedAt")}
                    value={formatDate(apiKey.updatedAt, null, language)}
                  />
                </>
              )}
            </Stack>
          ),
        },
        {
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
        },
      ]}
    />
  );
}
