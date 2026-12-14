import { useEffect, useState } from "react";
import {
  Alert,
  Badge,
  Button,
  Divider,
  Group,
  Stack,
  Text,
} from "@mantine/core";
import { useForm } from "@mantine/form";
import { useTranslations } from "@/i18n";
import { getConsoleAppConfig } from "@/lib/env";
import {
  OAuthTokenEndpointAuthMethod,
  type CreateOAuthClientRequest,
  type CreateOAuthClientResponse,
  type OAuthClient,
  type RotateOAuthClientSecretResponse,
  type UpdateOAuthClientRequest,
} from "@/services/types";
import { CodeBox, EntityPanel, type EntityPanelTab } from "@/components";
import {
  oauthClientToFormValues,
  toCreateOAuthClientRequest,
  toUpdateOAuthClientRequest,
  validateOAuthClientForm,
  type OAuthClientFormValues,
} from "./form";
import OAuthClientFormFields from "./oauth-client-form-fields";

interface Props {
  oauthClient: OAuthClient | null;
  onClose: () => void;
  onCreate: (
    oauthClient: CreateOAuthClientRequest,
  ) => Promise<CreateOAuthClientResponse | null>;
  onDelete: (clientId: string) => Promise<boolean>;
  onDisable: (clientId: string) => Promise<OAuthClient | null>;
  onEnable: (clientId: string) => Promise<OAuthClient | null>;
  onRotateSecret: (
    clientId: string,
  ) => Promise<RotateOAuthClientSecretResponse | null>;
  onUpdate: (
    clientId: string,
    oauthClient: UpdateOAuthClientRequest,
  ) => Promise<OAuthClient | null>;
  opened: boolean;
}

/** Clients that authenticate with a shared secret, which can be rotated. */
function clientIsConfidential(oauthClient: OAuthClient) {
  return (
    oauthClient.tokenEndpointAuthMethod ===
      OAuthTokenEndpointAuthMethod.ClientSecretBasic ||
    oauthClient.tokenEndpointAuthMethod ===
      OAuthTokenEndpointAuthMethod.ClientSecretPost
  );
}

const OAuthClientPanel: React.FC<Props> = ({
  oauthClient,
  onClose,
  onCreate,
  onDelete,
  onDisable,
  onEnable,
  onRotateSecret,
  onUpdate,
  opened,
}) => {
  const t = useTranslations();
  const consoleClientId = getConsoleAppConfig().oauthClientId;
  const [secret, setSecret] = useState<string | null>(null);
  const [rotateOpen, setRotateOpen] = useState(false);
  const [rotating, setRotating] = useState(false);
  const [statusPending, setStatusPending] = useState(false);

  const form = useForm<OAuthClientFormValues>({
    initialValues: oauthClientToFormValues(oauthClient),
    validate: validateOAuthClientForm(t),
  });

  // The panel stays open across create and edit, so rebase the form every time
  // it opens or starts editing another entity. Otherwise a discarded draft
  // comes back on the next open.
  useEffect(() => {
    const values = oauthClientToFormValues(oauthClient);
    form.setInitialValues(values);
    form.setValues(values);
    form.resetDirty();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opened, oauthClient?.clientId]);

  useEffect(() => {
    if (opened) return;
    setSecret(null);
    setRotateOpen(false);
    setRotating(false);
    setStatusPending(false);
  }, [opened]);

  const rebase = (client: OAuthClient) => {
    const values = oauthClientToFormValues(client);
    form.setInitialValues(values);
    form.setValues(values);
    form.resetDirty();
  };

  const save = async (values: OAuthClientFormValues) => {
    const saved = oauthClient
      ? await onUpdate(oauthClient.clientId, toUpdateOAuthClientRequest(values))
      : await onCreate(toCreateOAuthClientRequest(values));

    if (!saved) return false;
    rebase(saved);
    const clientSecret =
      "clientSecret" in saved && typeof saved.clientSecret === "string"
        ? saved.clientSecret
        : null;
    if (clientSecret) setSecret(clientSecret);
    return true;
  };

  const toggleStatus = async () => {
    if (!oauthClient) return;
    setStatusPending(true);
    try {
      if (oauthClient.enabled) await onDisable(oauthClient.clientId);
      else await onEnable(oauthClient.clientId);
    } finally {
      setStatusPending(false);
    }
  };

  const rotate = async () => {
    if (!oauthClient) return;
    setRotating(true);
    try {
      const response = await onRotateSecret(oauthClient.clientId);
      if (!response) return;
      setRotateOpen(false);
      setSecret(response.clientSecret);
    } finally {
      setRotating(false);
    }
  };

  // The one-time secret closes back to the form; the close button and the
  // drawer then close the panel.
  const requestClose = () => {
    if (secret) {
      setSecret(null);
      return;
    }
    onClose();
  };

  const tabError = (fields: string[]) => {
    const messages = fields
      .map((field) => form.errors[field])
      .filter(
        (error): error is string =>
          typeof error === "string" && error.length > 0,
      );
    return messages.length > 0 ? [...new Set(messages)].join(" · ") : undefined;
  };

  const details: EntityPanelTab = {
    value: "details",
    label: t("details"),
    error: tabError([
      "name",
      "tokenEndpointAuthMethod",
      "grantTypes",
      "responseTypes",
      "jwks",
      "scopes",
    ]),
    content: (
      <Stack gap="md">
        {oauthClient && (
          <>
            <Group justify="space-between" wrap="wrap" gap="sm">
              <Badge color={oauthClient.enabled ? "teal" : "red"}>
                {oauthClient.enabled ? t("enabled") : t("disabled")}
              </Badge>
              {oauthClient.clientId !== consoleClientId && (
                <Group gap="sm">
                  {clientIsConfidential(oauthClient) && !rotateOpen && (
                    <Button
                      type="button"
                      variant="light"
                      color="cyan"
                      onClick={() => setRotateOpen(true)}
                    >
                      {t("rotateSecret")}
                    </Button>
                  )}
                  {!rotateOpen && (
                    <Button
                      type="button"
                      variant="light"
                      color={oauthClient.enabled ? "red" : "teal"}
                      loading={statusPending}
                      onClick={() => void toggleStatus()}
                    >
                      {oauthClient.enabled ? t("disable") : t("enable")}
                    </Button>
                  )}
                </Group>
              )}
            </Group>

            {rotateOpen && (
              <Alert color="cyan" title={t("rotateSecret")}>
                <Stack gap="sm">
                  <Text size="sm">
                    {t("confirmRotateOAuthClientSecret", {
                      name: oauthClient.name,
                    })}
                  </Text>
                  <Group justify="flex-end" gap="sm">
                    <Button
                      type="button"
                      variant="default"
                      onClick={() => setRotateOpen(false)}
                    >
                      {t("cancel")}
                    </Button>
                    <Button
                      type="button"
                      color="cyan"
                      loading={rotating}
                      onClick={() => void rotate()}
                    >
                      {t("rotateSecret")}
                    </Button>
                  </Group>
                </Stack>
              </Alert>
            )}

            <Divider />
          </>
        )}

        <OAuthClientFormFields
          clientIdReadOnly={Boolean(oauthClient)}
          form={form}
          section="details"
        />
      </Stack>
    ),
  };

  const endpoints: EntityPanelTab = {
    value: "endpoints",
    label: t("endpoints"),
    error: tabError(["redirectUris"]),
    content: <OAuthClientFormFields form={form} section="endpoints" />,
  };

  const attributes: EntityPanelTab = {
    value: "attributes",
    label: t("attributes"),
    error: tabError(["attrs"]),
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
      title={oauthClient?.name ?? t("newOAuthClient")}
      onClose={requestClose}
      creating={!oauthClient}
      dirty={form.isDirty()}
      tabs={[details, endpoints, attributes]}
      primary={{
        label: t("save"),
        disabled: rotating || statusPending,
        onClick: async () => {
          if (form.validate().hasErrors) return false;
          return save(form.values);
        },
      }}
      destructive={
        oauthClient && oauthClient.clientId !== consoleClientId
          ? {
              label: t("deleteOAuthClient"),
              onClick: () => onDelete(oauthClient.clientId),
              confirmation: {
                message: t("confirmDeleteOAuthClient", {
                  name: oauthClient.name,
                }),
                word: "delete",
                confirmLabel: t("deleteOAuthClient"),
              },
            }
          : undefined
      }
      secret={secret ? { label: t("clientSecret"), value: secret } : null}
    />
  );
};

export default OAuthClientPanel;
