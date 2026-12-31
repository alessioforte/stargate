import { useEffect, useState } from "react";
import { Badge, Button, Divider, Group, Stack } from "@mantine/core";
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
import {
  CodeBox,
  EntityPanel,
  type EntityPanelAction,
  type EntityPanelTab,
} from "@/components";
import {
  oauthClientToFormValues,
  skipConsentFromAttrs,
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
  // The Console's own client can be neither deleted, disabled, nor rotated.
  const managedClient =
    oauthClient?.clientId === getConsoleAppConfig().oauthClientId
      ? null
      : oauthClient;
  const [secret, setSecret] = useState<{
    clientId: string;
    value: string;
  } | null>(null);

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
    if (clientSecret) {
      setSecret({ clientId: saved.clientId, value: clientSecret });
    }
    return true;
  };

  const statusAction: EntityPanelAction = {
    label: oauthClient?.enabled ? t("disable") : t("enable"),
    onClick: async () => {
      if (!oauthClient) return false;
      const updated = oauthClient.enabled
        ? await onDisable(oauthClient.clientId)
        : await onEnable(oauthClient.clientId);
      // Changing status leaves the current form values and dirty state intact.
      return updated !== null;
    },
  };

  const rotate = async (clientId: string) => {
    const response = await onRotateSecret(clientId);
    if (!response) return false;
    setSecret({ clientId: response.clientId, value: response.clientSecret });
    return true;
  };

  const visibleSecret =
    secret && oauthClient?.clientId === secret.clientId ? secret : null;

  // The one-time secret closes back to the form; the close button and the
  // drawer then close the panel.
  const requestClose = () => {
    if (visibleSecret) {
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
    content: ({ pending, run }) => (
      <Stack gap="md">
        {oauthClient && (
          <>
            <Group justify="space-between" wrap="wrap" gap="sm">
              <Badge color={oauthClient.enabled ? "teal" : "red"}>
                {oauthClient.enabled ? t("enabled") : t("disabled")}
              </Badge>
              {managedClient && (
                <Button
                  type="button"
                  variant="light"
                  color={oauthClient.enabled ? "red" : "teal"}
                  disabled={pending}
                  loading={pending}
                  onClick={() => void run(statusAction)}
                >
                  {statusAction.label}
                </Button>
              )}
            </Group>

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
        onChange={(value) =>
          form.setValues({
            attrs: value,
            skipConsent:
              skipConsentFromAttrs(value) ?? form.getValues().skipConsent,
          })
        }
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
        onClick: async () => {
          if (form.validate().hasErrors) return false;
          return save(form.values);
        },
      }}
      destructive={
        managedClient
          ? {
              label: t("deleteOAuthClient"),
              onClick: () => onDelete(managedClient.clientId),
              confirmation: {
                message: t("confirmDeleteOAuthClient", {
                  name: managedClient.name,
                }),
                word: "delete",
                confirmLabel: t("deleteOAuthClient"),
              },
            }
          : undefined
      }
      secondaryDestructive={
        managedClient && clientIsConfidential(managedClient)
          ? {
              label: t("rotateSecret"),
              keepOpen: true,
              onClick: () => rotate(managedClient.clientId),
              confirmation: {
                message: t("confirmRotateOAuthClientSecret", {
                  name: managedClient.name,
                }),
              },
            }
          : undefined
      }
      secret={
        visibleSecret
          ? { label: t("clientSecret"), value: visibleSecret.value }
          : null
      }
    />
  );
};

export default OAuthClientPanel;
