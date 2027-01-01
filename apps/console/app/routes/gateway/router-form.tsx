import { useMemo } from "react";
import {
  Divider,
  Group,
  MultiSelect,
  NumberInput,
  Select,
  Switch,
  TextInput,
} from "@mantine/core";
import { useTranslations } from "@/i18n";
import type { JsonValue } from "@/services/types";
import { isRecord } from "./config-utils";
import {
  optionalFields,
  optionalNumber,
  optionalText,
  type FormFields,
} from "./form-edits";
import GatewayEntityForm from "./gateway-entity-form";
import {
  nameOptions,
  optionalPositiveInteger,
  positiveInteger,
  type GatewayNamedFormProps,
} from "./gateway-form-utils";
import MatchExpressionEditor from "./match-expression-editor";
import {
  formValuesToMatch,
  matchToFormValues,
  validateMatch,
  type MatchValues,
} from "./match-expression-utils";
import { useObjectForm } from "./use-object-form";

interface Props extends GatewayNamedFormProps {
  middlewareNames: string[];
  policyNames: string[];
  serviceNames: string[];
}

interface FormValues {
  name: string;
  priority: number | string;
  allowEncodedSlashes: boolean;
  matcher: MatchValues;
  service: string;
  middlewares: string[];
  policies: string[];
  quotaCost: number | string;
  responseMode: "finite" | "stream";
  requestTimeout: string;
  uploadIdleTimeout: string;
  maxMessageBytes: number | string;
  maxFrameBytes: number | string;
}

interface ValidationContext {
  middlewareNames: string[];
  policyNames: string[];
  serviceNames: string[];
}

function stringsToForm(value: JsonValue | undefined) {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === "string");
}

function routerToFormValues(
  selectedName: string,
  selectedValue: JsonValue | null,
): FormValues {
  if (!isRecord(selectedValue)) {
    return {
      name: selectedName,
      priority: 100,
      allowEncodedSlashes: false,
      matcher: matchToFormValues(null),
      service: "",
      middlewares: [],
      policies: [],
      quotaCost: "",
      responseMode: "finite",
      requestTimeout: "",
      uploadIdleTimeout: "",
      maxMessageBytes: "",
      maxFrameBytes: "",
    };
  }

  const timeouts = isRecord(selectedValue.timeouts)
    ? selectedValue.timeouts
    : {};
  const websocket = isRecord(selectedValue.websocket)
    ? selectedValue.websocket
    : {};
  return {
    name: selectedName,
    priority:
      typeof selectedValue.priority === "number" ? selectedValue.priority : "",
    allowEncodedSlashes: selectedValue.allow_encoded_slashes === true,
    matcher: matchToFormValues(selectedValue.match),
    service:
      typeof selectedValue.service === "string" ? selectedValue.service : "",
    middlewares: stringsToForm(selectedValue.middlewares),
    policies: stringsToForm(selectedValue.policies),
    responseMode:
      selectedValue.response_mode === "stream" ? "stream" : "finite",
    requestTimeout:
      typeof timeouts.request === "string" ? timeouts.request : "",
    uploadIdleTimeout:
      typeof timeouts.upload_idle === "string" ? timeouts.upload_idle : "",
    maxMessageBytes:
      typeof websocket.max_message_bytes === "number"
        ? websocket.max_message_bytes
        : "",
    maxFrameBytes:
      typeof websocket.max_frame_bytes === "number"
        ? websocket.max_frame_bytes
        : "",
    quotaCost:
      typeof selectedValue.quota_cost === "number"
        ? selectedValue.quota_cost
        : "",
  };
}

function hasUnknownReference(values: string[], names: string[]) {
  return values.some((value) => !names.includes(value));
}

function validateRouter(values: FormValues, context: ValidationContext) {
  if (!values.service) return "serviceReferenceRequired";
  if (!context.serviceNames.includes(values.service)) {
    return "unknownServiceReference";
  }
  if (hasUnknownReference(values.middlewares, context.middlewareNames)) {
    return "unknownMiddlewareReference";
  }
  if (hasUnknownReference(values.policies, context.policyNames)) {
    return "unknownPolicyReference";
  }
  if (!Number.isInteger(optionalNumber(values.priority) ?? 0)) {
    return "invalidPriority";
  }
  if (
    optionalPositiveInteger(values.maxMessageBytes) === null ||
    optionalPositiveInteger(values.maxFrameBytes) === null
  ) {
    return "invalidWebSocketLimit";
  }

  const matchError = validateMatch(values.matcher);
  if (matchError) return matchError;

  return values.responseMode !== "stream" &&
    [values.requestTimeout, values.uploadIdleTimeout].some(
      (timeout) => timeout.trim() === "none",
    )
    ? "timeoutNoneRequiresStream"
    : null;
}

function formValuesToRouter(values: FormValues): FormFields {
  return {
    response_mode: values.responseMode,
    allow_encoded_slashes: values.allowEncodedSlashes,
    match: formValuesToMatch(values.matcher),
    service: values.service,
    middlewares: values.middlewares,
    policies: values.policies,
    priority: optionalNumber(values.priority),
    quota_cost: positiveInteger(values.quotaCost) ?? undefined,
    timeouts: optionalFields({
      request: optionalText(values.requestTimeout),
      upload_idle: optionalText(values.uploadIdleTimeout),
    }),
    websocket: optionalFields({
      max_message_bytes: optionalNumber(values.maxMessageBytes),
      max_frame_bytes: optionalNumber(values.maxFrameBytes),
    }),
  };
}

const RouterForm: React.FC<Props> = (props) => {
  const { middlewareNames, policyNames, serviceNames } = props;
  const t = useTranslations();
  const form = useObjectForm(
    props,
    routerToFormValues,
    (values) =>
      validateRouter(values, { middlewareNames, policyNames, serviceNames }),
    formValuesToRouter,
  );
  const { values, setField } = form;
  const serviceOptions = useMemo(
    () => nameOptions(serviceNames),
    [serviceNames],
  );
  const middlewareOptions = useMemo(
    () => nameOptions(middlewareNames),
    [middlewareNames],
  );
  const policyOptions = useMemo(() => nameOptions(policyNames), [policyNames]);

  return (
    <GatewayEntityForm form={form} panel={props}>
      <TextInput
        variant="filled"
        label={t("objectName")}
        value={values.name}
        onChange={(event) => setField("name", event.currentTarget.value)}
      />
      <NumberInput
        step={1}
        allowDecimal={false}
        variant="filled"
        label={t("priority")}
        value={values.priority}
        onChange={(priority) => setField("priority", priority)}
      />
      <Switch
        label={t("allowEncodedSlashes")}
        description={t("allowEncodedSlashesDescription")}
        checked={values.allowEncodedSlashes}
        onChange={(event) =>
          setField("allowEncodedSlashes", event.currentTarget.checked)
        }
      />
      <Select
        variant="filled"
        label={t("responseMode")}
        description={t("responseModeDescription")}
        value={values.responseMode}
        data={[
          { value: "finite", label: t("responseModeFinite") },
          { value: "stream", label: t("responseModeStream") },
        ]}
        onChange={(mode) =>
          setField("responseMode", mode === "stream" ? "stream" : "finite")
        }
      />
      <NumberInput
        min={1}
        step={1}
        allowDecimal={false}
        variant="filled"
        label={t("quotaCost")}
        value={values.quotaCost}
        onChange={(cost) => setField("quotaCost", cost)}
      />
      <TextInput
        variant="filled"
        label={t("routerRequestTimeout")}
        description={t("routerTimeoutDescription")}
        value={values.requestTimeout}
        onChange={(event) =>
          setField("requestTimeout", event.currentTarget.value)
        }
      />
      <TextInput
        variant="filled"
        label={t("routerUploadIdleTimeout")}
        description={t("routerTimeoutDescription")}
        value={values.uploadIdleTimeout}
        onChange={(event) =>
          setField("uploadIdleTimeout", event.currentTarget.value)
        }
      />
      <Group grow align="flex-start">
        <NumberInput
          min={1}
          step={1}
          allowDecimal={false}
          variant="filled"
          label={t("webSocketMessageLimit")}
          description={t("webSocketMessageLimitDescription")}
          value={values.maxMessageBytes}
          onChange={(limit) => setField("maxMessageBytes", limit)}
        />
        <NumberInput
          min={1}
          step={1}
          allowDecimal={false}
          variant="filled"
          label={t("webSocketFrameLimit")}
          description={t("webSocketFrameLimitDescription")}
          value={values.maxFrameBytes}
          onChange={(limit) => setField("maxFrameBytes", limit)}
        />
      </Group>
      <Select
        searchable
        variant="filled"
        label={t("service")}
        placeholder={t("selectService")}
        data={serviceOptions}
        value={values.service || null}
        onChange={(service) => setField("service", service ?? "")}
      />
      <MultiSelect
        searchable
        clearable
        variant="filled"
        label={t("middlewares")}
        data={middlewareOptions}
        value={values.middlewares}
        onChange={(middlewares) => setField("middlewares", middlewares)}
      />
      <MultiSelect
        searchable
        clearable
        variant="filled"
        label={t("policies")}
        data={policyOptions}
        value={values.policies}
        onChange={(policies) => setField("policies", policies)}
      />
      <Divider />

      <MatchExpressionEditor
        value={values.matcher}
        onChange={(matcher) => setField("matcher", matcher)}
      />
    </GatewayEntityForm>
  );
};

export default RouterForm;
