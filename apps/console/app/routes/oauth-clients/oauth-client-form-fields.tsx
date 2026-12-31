import {
  Checkbox,
  Select,
  Stack,
  Switch,
  TagsInput,
  TextInput,
  Textarea,
} from "@mantine/core";
import type { UseFormReturnType } from "@mantine/form";
import { useTranslations } from "@/i18n";
import {
  OAuthTokenEndpointAuthMethod,
  type OAuthGrantType,
  type OAuthResponseType,
} from "@/services/types";
import {
  attrsObject,
  attrsWithSkipConsent,
  type OAuthClientFormValues,
} from "./form";
import {
  oauthGrantTypeTranslationKeys,
  oauthGrantTypeValues,
  oauthResponseTypeTranslationKeys,
  oauthResponseTypeValues,
  oauthTokenEndpointAuthMethodTranslationKeys,
  oauthTokenEndpointAuthMethodValues,
} from "./options";

interface Props {
  clientIdReadOnly?: boolean;
  form: UseFormReturnType<OAuthClientFormValues>;
  section: "details" | "endpoints";
}

const OAuthClientFormFields: React.FC<Props> = ({
  clientIdReadOnly = false,
  form,
  section,
}) => {
  const t = useTranslations();

  if (section === "endpoints") {
    return (
      <Stack gap="md">
        <TagsInput
          variant="filled"
          label={t("redirectUris")}
          {...form.getInputProps("redirectUris")}
        />
        <TagsInput
          variant="filled"
          label={t("postLogoutRedirectUris")}
          description={t("postLogoutRedirectUrisDescription")}
          {...form.getInputProps("postLogoutRedirectUris")}
        />
        <TextInput
          variant="filled"
          label={t("backchannelLogoutUri")}
          description={t("backchannelLogoutUriDescription")}
          {...form.getInputProps("backchannelLogoutUri")}
        />
        <Checkbox
          label={t("backchannelLogoutSessionRequired")}
          description={t("backchannelLogoutSessionRequiredDescription")}
          {...form.getInputProps("backchannelLogoutSessionRequired", {
            type: "checkbox",
          })}
        />
        <TextInput
          variant="filled"
          label={t("initiateLoginUri")}
          description={t("initiateLoginUriDescription")}
          {...form.getInputProps("initiateLoginUri")}
        />
      </Stack>
    );
  }

  const attrs = attrsObject(form.values.attrs);
  const skipConsent = attrs?.skip_consent === true;
  const firstParty = attrs?.first_party === true;
  const skipConsentDescription =
    attrs === null
      ? t("skipConsentInvalidAttrs")
      : firstParty
        ? t("skipConsentFirstPartyDescription")
        : t("skipConsentDescription");

  return (
    <Stack gap="md">
      <TextInput
        readOnly={clientIdReadOnly}
        variant="filled"
        label={t("clientId")}
        {...form.getInputProps("clientId")}
      />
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
      <Switch
        label={t("skipConsent")}
        description={skipConsentDescription}
        checked={skipConsent}
        disabled={attrs === null}
        onChange={(event) => {
          const next = attrsWithSkipConsent(
            form.values.attrs,
            event.currentTarget.checked,
          );
          if (next !== null) form.setFieldValue("attrs", next);
        }}
      />
      <Select
        allowDeselect={false}
        variant="filled"
        label={t("tokenEndpointAuthMethod")}
        data={oauthTokenEndpointAuthMethodValues.map((method) => ({
          value: method,
          label: t(oauthTokenEndpointAuthMethodTranslationKeys[method]),
        }))}
        {...form.getInputProps("tokenEndpointAuthMethod")}
      />
      {form.values.tokenEndpointAuthMethod ===
        OAuthTokenEndpointAuthMethod.PrivateKeyJwt && (
        <>
          <Textarea
            autosize
            minRows={4}
            variant="filled"
            label={t("jwks")}
            description={t("jwksDescription")}
            styles={{
              input: { fontFamily: "var(--mantine-font-family-monospace)" },
            }}
            {...form.getInputProps("jwks")}
          />
          <TextInput
            variant="filled"
            label={t("jwksUri")}
            description={t("jwksUriDescription")}
            {...form.getInputProps("jwksUri")}
          />
        </>
      )}
      <Checkbox.Group
        label={t("grantTypes")}
        value={form.values.grantTypes}
        error={form.errors.grantTypes}
        onChange={(value) => {
          form.setFieldValue("grantTypes", value as OAuthGrantType[]);
        }}
      >
        <Stack gap="xs">
          {oauthGrantTypeValues.map((grantType) => (
            <Checkbox
              key={grantType}
              value={grantType}
              label={t(oauthGrantTypeTranslationKeys[grantType])}
            />
          ))}
        </Stack>
      </Checkbox.Group>
      <Checkbox.Group
        label={t("responseTypes")}
        value={form.values.responseTypes}
        error={form.errors.responseTypes}
        onChange={(value) => {
          form.setFieldValue("responseTypes", value as OAuthResponseType[]);
        }}
      >
        <Stack gap="xs">
          {oauthResponseTypeValues.map((responseType) => (
            <Checkbox
              key={responseType}
              value={responseType}
              label={t(oauthResponseTypeTranslationKeys[responseType])}
            />
          ))}
        </Stack>
      </Checkbox.Group>
      <TagsInput
        variant="filled"
        label={t("scopes")}
        {...form.getInputProps("scopes")}
      />
      <TagsInput
        variant="filled"
        label={t("audiences")}
        {...form.getInputProps("audiences")}
      />
    </Stack>
  );
};

export default OAuthClientFormFields;
