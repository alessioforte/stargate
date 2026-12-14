import OnStoreErrorSelect, { type OnStoreError } from "./on-store-error-select";
import { useMemo } from "react";
import {
  Checkbox,
  Divider,
  Group,
  Select,
  Stack,
  TextInput,
} from "@mantine/core";
import { useTranslations } from "@/i18n";
import type { JsonValue } from "@/services/types";
import { isRecord, type JsonRecord } from "./config-utils";
import GatewayEntityForm from "./gateway-entity-form";
import {
  nameOptions,
  type BuildResult,
  type GatewayNamedFormProps,
} from "./gateway-form-utils";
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
  resource: string;
  env: EnvProfile;
  rateLimit: string;
  quotaLimit: string;
  scope: PolicyScope;
  onMissing: OnMissing;
  onStoreError: OnStoreError;
}

interface BuildContext {
  rateLimitNames: string[];
  quotaLimitNames: string[];
}

const defaultValues: FormValues = {
  name: "",
  kind: "auth",
  authStrategies: ["jwt"],
  audience: "",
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

function formValuesToPolicy(
  values: FormValues,
  context: BuildContext,
): BuildResult {
  switch (values.kind) {
    case "auth":
      if (values.authStrategies.length === 0) {
        return { errorKey: "authStrategiesRequired", value: null };
      }

      if (values.authStrategies.includes("oauth") && !values.audience.trim()) {
        return { errorKey: "audienceRequired", value: null };
      }

      return {
        errorKey: null,
        value: {
          kind: "auth",
          strategies: values.authStrategies,
          ...(values.authStrategies.includes("oauth")
            ? { audience: values.audience.trim() }
            : {}),
        },
      };
    case "access_control": {
      const resource = values.resource.trim();
      if (!resource) return { errorKey: "resourceRequired", value: null };

      const policy: JsonRecord = {
        kind: "access_control",
        resource,
      };
      if (values.env !== "none") policy.env = values.env;

      return {
        errorKey: null,
        value: policy,
      };
    }
    case "rate_limit": {
      const limit = values.rateLimit.trim();
      const limitError = validateLimitReference(limit, context.rateLimitNames);
      if (limitError) return { errorKey: limitError, value: null };

      const policy: JsonRecord = {
        kind: "rate_limit",
        limit,
      };
      if (values.onStoreError !== "allow")
        policy.on_store_error = values.onStoreError;
      if (values.scope !== "subject") policy.scope = values.scope;
      if (values.scope === "org" && values.onMissing !== "skip") {
        policy.on_missing = values.onMissing;
      }

      return {
        errorKey: null,
        value: policy,
      };
    }
    case "quota": {
      const limit = values.quotaLimit.trim();
      const limitError = validateLimitReference(limit, context.quotaLimitNames);
      if (limitError) return { errorKey: limitError, value: null };

      const policy: JsonRecord = {
        kind: "quota",
        limit,
      };
      if (values.onStoreError !== "allow")
        policy.on_store_error = values.onStoreError;
      if (values.scope !== "subject") policy.scope = values.scope;
      if (values.scope === "org" && values.onMissing !== "skip") {
        policy.on_missing = values.onMissing;
      }

      return {
        errorKey: null,
        value: policy,
      };
    }
  }
}

const PolicyForm: React.FC<Props> = (props) => {
  const { rateLimitNames, quotaLimitNames } = props;
  const t = useTranslations();
  const form = useObjectForm(props, policyToFormValues, (values) =>
    formValuesToPolicy(values, { rateLimitNames, quotaLimitNames }),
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
