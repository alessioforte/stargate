import { useEffect, useRef, useState } from "react";
import {
  Badge,
  CloseButton,
  SegmentedControl,
  Select,
  Stack,
  TextInput,
} from "@mantine/core";
import { useForm } from "@mantine/form";
import { AsyncSearchSelect, CodeBox, EntityPanel } from "@/components";
import type { AsyncSearchSelectOption } from "@/components/async-search-select/async-search-select";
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
    ownerId: "",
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
  const [secret, setSecret] = useState<string | null>(null);
  // Tab content unmounts, so keep the selected owner label outside the search field.
  const [ownerLabel, setOwnerLabel] = useState("");
  const ownerOptions = useRef<AsyncSearchSelectOption[]>([]);
  const [userOrgOptions, setUserOrgOptions] = useState<
    AsyncSearchSelectOption[]
  >([]);
  const form = useForm({
    initialValues: formValues(apiKey),
    validate: {
      label: (value) => (value.trim() ? null : t("labelRequired")),
      ownerId: (value) => (apiKey || value ? null : t("ownerRequired")),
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
    setOwnerLabel("");
    ownerOptions.current = [];
    if (!opened) setSecret(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opened, apiKey?.id]);

  const { ownerId, ownerType } = form.values;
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
        userId: values.ownerType === "user" ? values.ownerId : null,
        serviceAccountId:
          values.ownerType === "service_account" ? values.ownerId : null,
        orgId:
          values.ownerType === "user" && values.orgId ? values.orgId : null,
      });
      if (!saved) return false;
      setSecret(saved.apiKey);
      form.resetDirty();
    }
    return true;
  };

  const ownerTypeLabel = t(ownerType === "user" ? "user" : "serviceAccount");
  const clearOwner = () => {
    form.setFieldValue("ownerId", "");
    form.setFieldValue("orgId", "");
    setOwnerLabel("");
    ownerOptions.current = [];
  };

  return (
    <EntityPanel
      opened={opened}
      onClose={onClose}
      title={secret ? t("apiKeyCreated") : (apiKey?.label ?? t("newApiKey"))}
      creating={!apiKey}
      dirty={form.isDirty()}
      primary={{ label: t("save"), onClick: save }}
      secret={
        secret
          ? {
              label: t("apiKey"),
              value: secret,
              warning: t("apiKeyOneTimeWarning"),
            }
          : null
      }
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
          error: form.errors.label || form.errors.ownerId,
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
                      clearOwner();
                      form.setFieldValue("ownerType", value as ApiKeyOwnerType);
                    }}
                    data={[
                      { value: "user", label: t("user") },
                      { value: "service_account", label: t("serviceAccount") },
                    ]}
                  />
                  {ownerId ? (
                    <TextInput
                      readOnly
                      variant="filled"
                      label={ownerTypeLabel}
                      value={ownerLabel}
                      rightSection={
                        <CloseButton
                          aria-label={t("clearOwner")}
                          onClick={clearOwner}
                        />
                      }
                    />
                  ) : (
                    <AsyncSearchSelect
                      key={ownerType}
                      label={ownerTypeLabel}
                      placeholder={t(
                        ownerType === "user"
                          ? "selectUser"
                          : "selectServiceAccount",
                      )}
                      fetchFn={async (query) => {
                        const options = await (ownerType === "user"
                          ? searchUserOptions(query)
                          : searchServiceAccountOptions(query));
                        ownerOptions.current = options;
                        return options;
                      }}
                      value={null}
                      error={form.errors.ownerId}
                      onChange={(value) => {
                        form.setFieldValue("ownerId", value ?? "");
                        form.setFieldValue("orgId", "");
                        setOwnerLabel(
                          ownerOptions.current.find(
                            (option) => option.value === value,
                          )?.label ?? "",
                        );
                      }}
                    />
                  )}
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
