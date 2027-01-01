import OnStoreErrorSelect, { type OnStoreError } from "./on-store-error-select";
import { useMemo } from "react";
import {
  Checkbox,
  Divider,
  Group,
  Select,
  Stack,
  Switch,
  TextInput,
} from "@mantine/core";
import { useTranslations } from "@/i18n";
import type { JsonValue } from "@/services/types";
import { isRecord } from "./config-utils";
import { identity, type FormFields } from "./form-edits";
import GatewayEntityForm from "./gateway-entity-form";
import { nameOptions, type GatewayNamedFormProps } from "./gateway-form-utils";
import {
  authStrategyOptions,
  envProfileOptions,
  isAuthStrategy,
  isEnvProfile,
  isOnMissing,
  isPolicyKind,
  isPolicyScope,
  onMissingOptions,
  policyKindOptions,
  policyScopeOptions,
  type AuthStrategy,
  type EnvProfile,
  type OnMissing,
  type PolicyKind,
  type PolicyScope,
} from "./schema-options";
import { useObjectForm } from "./use-object-form";

interface Props extends GatewayNamedFormProps {
  rateLimitNames: string[];
  quotaLimitNames: string[];
}

interface FormValues {
  name: string;
  kind: PolicyKind;
  authStrategies: AuthStrategy[];
  audience: string;
  allowQueryToken: boolean;
  resource: string;
  env: EnvProfile;
  rateLimit: string;
  quotaLimit: string;
  scope: PolicyScope;
  onMissing: OnMissing;
  onStoreError: OnStoreError;
}

interface ValidationContext {
  rateLimitNames: string[];
  quotaLimitNames: string[];
}

const defaultValues: FormValues = {
  name: "",
  kind: "auth",
  authStrategies: ["jwt"],
  audience: "",
  allowQueryToken: false,
  resource: "",
  env: "none",
  rateLimit: "",
  quotaLimit: "",
  scope: "subject",
  onMissing: "skip",
  onStoreError: "allow",
};

function policyToFormValues(
  selectedName: string,
  selectedValue: JsonValue | null,
): FormValues {
  if (!isRecord(selectedValue)) {
    return { ...defaultValues, name: selectedName };
  }

  return {
    ...defaultValues,
    name: selectedName,
    kind: isPolicyKind(selectedValue.kind) ? selectedValue.kind : "auth",
    authStrategies: Array.isArray(selectedValue.strategies)
      ? selectedValue.strategies.filter(isAuthStrategy)
      : defaultValues.authStrategies,
    audience:
      typeof selectedValue.audience === "string" ? selectedValue.audience : "",
    allowQueryToken: selectedValue.allow_query_token === true,
    resource:
      typeof selectedValue.resource === "string" ? selectedValue.resource : "",
    env: isEnvProfile(selectedValue.env) ? selectedValue.env : "none",
    rateLimit:
      typeof selectedValue.limit === "string" ? selectedValue.limit : "",
    quotaLimit:
      typeof selectedValue.limit === "string" ? selectedValue.limit : "",
    scope: isPolicyScope(selectedValue.scope)
      ? selectedValue.scope
      : defaultValues.scope,
    onStoreError: selectedValue.on_store_error === "deny" ? "deny" : "allow",
    onMissing: isOnMissing(selectedValue.on_missing)
      ? selectedValue.on_missing
      : defaultValues.onMissing,
  };
}

function validateLimitReference(value: string, limitNames: string[]) {
  if (!value) return "limitReferenceRequired";
  if (!limitNames.includes(value)) return "unknownLimitReference";
  return null;
}

function validatePolicy(values: FormValues, context: ValidationContext) {
  switch (values.kind) {
    case "auth":
      if (values.authStrategies.length === 0) return "authStrategiesRequired";
      return values.authStrategies.includes("oauth") && !values.audience.trim()
        ? "audienceRequired"
        : null;
    case "access_control":
      return values.resource.trim() ? null : "resourceRequired";
    case "rate_limit":
      return validateLimitReference(values.rateLimit, context.rateLimitNames);
    case "quota":
      return validateLimitReference(values.quotaLimit, context.quotaLimitNames);
  }
}

function policySettings(values: FormValues): FormFields {
  switch (values.kind) {
    case "auth":
      return {
        strategies: values.authStrategies,
        audience: values.authStrategies.includes("oauth")
          ? values.audience.trim()
          : undefined,
        allow_query_token: values.allowQueryToken,
      };
    case "access_control":
      return {
        resource: values.resource.trim(),
        env: values.env === "none" ? undefined : values.env,
      };
    case "rate_limit":
    case "quota":
      return {
        limit: values.kind === "quota" ? values.quotaLimit : values.rateLimit,
        scope: values.scope,
        on_missing: values.scope === "org" ? values.onMissing : undefined,
        on_store_error: values.onStoreError,
      };
  }
}

function formValuesToPolicy(values: FormValues): FormFields {
  return {
    [identity]: values.kind,
    kind: values.kind,
    ...policySettings(values),
  };
}

const PolicyForm: React.FC<Props> = (props) => {
  const { rateLimitNames, quotaLimitNames } = props;
  const t = useTranslations();
  const form = useObjectForm(
    props,
    policyToFormValues,
    (values) => validatePolicy(values, { rateLimitNames, quotaLimitNames }),
    formValuesToPolicy,
  );
  const { values, setField } = form;
  const limitOptions = useMemo(
    () =>
      nameOptions(values.kind === "quota" ? quotaLimitNames : rateLimitNames),
    [values.kind, rateLimitNames, quotaLimitNames],
  );

  return (
    <GatewayEntityForm form={form} panel={props}>
      <TextInput
        variant="filled"
        label={t("objectName")}
        value={values.name}
        onChange={(event) => setField("name", event.currentTarget.value)}
      />
      <Select
        allowDeselect={false}
        variant="filled"
        label={t("kind")}
        data={policyKindOptions}
        value={values.kind}
        onChange={(kind) =>
          setField("kind", (kind ?? values.kind) as PolicyKind)
        }
      />

      <Divider />

      {values.kind === "auth" && (
        <Stack gap="md">
          <Checkbox.Group
            label={t("authStrategies")}
            value={values.authStrategies}
            onChange={(strategies) =>
              setField("authStrategies", strategies.filter(isAuthStrategy))
            }
          >
            <Stack mt="xs" gap="xs">
              {authStrategyOptions.map((strategy) => (
                <Checkbox
                  key={strategy.value}
                  value={strategy.value}
                  label={strategy.label}
                />
              ))}
            </Stack>
          </Checkbox.Group>
          {values.authStrategies.includes("oauth") && (
            <TextInput
              variant="filled"
              label={t("audience")}
              value={values.audience}
              onChange={(event) =>
                setField("audience", event.currentTarget.value)
              }
            />
          )}
          <Switch
            label={t("allowQueryToken")}
            description={t("allowQueryTokenDescription")}
            checked={values.allowQueryToken}
            onChange={(event) =>
              setField("allowQueryToken", event.currentTarget.checked)
            }
          />
        </Stack>
      )}

      {values.kind === "access_control" && (
        <Stack gap="md">
          <TextInput
            variant="filled"
            label={t("resource")}
            value={values.resource}
            onChange={(event) =>
              setField("resource", event.currentTarget.value)
            }
          />
          <Select
            allowDeselect={false}
            variant="filled"
            label={t("envProfile")}
            data={envProfileOptions}
            value={values.env}
            onChange={(env) =>
              setField("env", (env ?? values.env) as EnvProfile)
            }
          />
        </Stack>
      )}

      {(values.kind === "rate_limit" || values.kind === "quota") && (
        <OnStoreErrorSelect
          value={values.onStoreError}
          onChange={(mode) => setField("onStoreError", mode)}
        />
      )}

      {values.kind === "rate_limit" && (
        <Stack gap="md">
          <Select
            searchable
            variant="filled"
            label={t("limit")}
            placeholder={t("selectLimit")}
            data={limitOptions}
            value={values.rateLimit || null}
            onChange={(limit) => setField("rateLimit", limit ?? "")}
          />
          <Select
            allowDeselect={false}
            variant="filled"
            label={t("scope")}
            data={policyScopeOptions}
            value={values.scope}
            onChange={(scope) =>
              setField("scope", (scope ?? values.scope) as PolicyScope)
            }
          />
          {values.scope === "org" && (
            <Select
              allowDeselect={false}
              variant="filled"
              label={t("onMissing")}
              data={onMissingOptions}
              value={values.onMissing}
              onChange={(value) =>
                setField("onMissing", (value ?? values.onMissing) as OnMissing)
              }
            />
          )}
        </Stack>
      )}

      {values.kind === "quota" && (
        <Stack gap="md">
          <Group grow align="flex-start">
            <Select
              searchable
              variant="filled"
              label={t("limit")}
              placeholder={t("selectLimit")}
              data={limitOptions}
              value={values.quotaLimit || null}
              onChange={(limit) => setField("quotaLimit", limit ?? "")}
            />
          </Group>
          <Select
            allowDeselect={false}
            variant="filled"
            label={t("scope")}
            data={policyScopeOptions}
            value={values.scope}
            onChange={(scope) =>
              setField("scope", (scope ?? values.scope) as PolicyScope)
            }
          />
          {values.scope === "org" && (
            <Select
              allowDeselect={false}
              variant="filled"
              label={t("onMissing")}
              data={onMissingOptions}
              value={values.onMissing}
              onChange={(value) =>
                setField("onMissing", (value ?? values.onMissing) as OnMissing)
              }
            />
          )}
        </Stack>
      )}
    </GatewayEntityForm>
  );
};

export default PolicyForm;
