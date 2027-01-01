import {
  Divider,
  Select,
  Stack,
  TagsInput,
  Text,
  TextInput,
} from "@mantine/core";
import { useTranslations } from "@/i18n";
import type { JsonValue } from "@/services/types";
import { isRecord } from "./config-utils";
import { identity, typedText, type FormFields } from "./form-edits";
import GatewayEntityForm from "./gateway-entity-form";
import {
  headersToFields,
  validateHeaders,
  type GatewayNamedFormProps,
} from "./gateway-form-utils";
import HeaderValueRows, { type HeaderValueRow } from "./header-value-rows";
import {
  isMiddlewareKind,
  middlewareKindOptions,
  type MiddlewareKind,
} from "./schema-options";
import { useObjectForm } from "./use-object-form";

interface FormValues {
  name: string;
  kind: MiddlewareKind;
  prefixes: string[];
  prefix: string;
  pattern: string;
  /** Loaded with a blank pattern, which is a mistake only when new. */
  blankPattern: boolean;
  replacement: string;
  requestAdd: HeaderValueRow[];
  requestSet: HeaderValueRow[];
  requestRemove: string[];
  responseAdd: HeaderValueRow[];
  responseSet: HeaderValueRow[];
  responseRemove: string[];
}

let rowId = 0;

function createHeader(name = "", value = ""): HeaderValueRow {
  rowId += 1;
  return {
    id: `middleware-header-${rowId}`,
    name,
    value,
  };
}

function defaultFormValues(selectedName: string): FormValues {
  return {
    name: selectedName,
    kind: "strip_prefix",
    prefixes: ["/api"],
    prefix: "/api",
    pattern: "^/api/(.*)$",
    blankPattern: false,
    replacement: "/$1",
    requestAdd: [],
    requestSet: [],
    requestRemove: [],
    responseAdd: [],
    responseSet: [],
    responseRemove: [],
  };
}

function stringsToForm(value: JsonValue | undefined) {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === "string");
}

function headersToForm(value: JsonValue | undefined) {
  if (!Array.isArray(value)) return [];

  return value.flatMap((item) => {
    if (!isRecord(item)) return [];
    return [
      createHeader(
        typeof item.name === "string" ? item.name : "",
        typeof item.value === "string" ? item.value : "",
      ),
    ];
  });
}

function middlewareToFormValues(
  selectedName: string,
  selectedValue: JsonValue | null,
): FormValues {
  const defaults = defaultFormValues(selectedName);
  if (!isRecord(selectedValue)) return defaults;

  const kind = isMiddlewareKind(selectedValue.kind)
    ? selectedValue.kind
    : defaults.kind;

  return {
    ...defaults,
    name: selectedName,
    kind,
    prefixes: stringsToForm(selectedValue.prefixes),
    prefix:
      typeof selectedValue.prefix === "string"
        ? selectedValue.prefix
        : defaults.prefix,
    pattern:
      typeof selectedValue.pattern === "string"
        ? selectedValue.pattern
        : defaults.pattern,
    blankPattern:
      typeof selectedValue.pattern === "string" &&
      !selectedValue.pattern.trim(),
    replacement:
      typeof selectedValue.replacement === "string"
        ? selectedValue.replacement
        : defaults.replacement,
    requestAdd: headersToForm(selectedValue.add),
    requestSet: headersToForm(selectedValue.set),
    requestRemove: stringsToForm(selectedValue.remove),
    responseAdd: headersToForm(selectedValue.add),
    responseSet: headersToForm(selectedValue.set),
    responseRemove: stringsToForm(selectedValue.remove),
  };
}

function validateMiddleware(values: FormValues) {
  switch (values.kind) {
    case "strip_prefix":
      return values.prefixes.length ? null : "prefixesRequired";
    case "add_prefix":
      return values.prefix.trim() ? null : "prefixRequired";
    case "replace_path_regex":
      return values.pattern.trim() || values.blankPattern
        ? null
        : "regexPatternRequired";
    case "preserve_host":
      return null;
    case "request_headers":
      return validateHeaders([...values.requestAdd, ...values.requestSet]);
    case "response_headers":
      return validateHeaders([...values.responseAdd, ...values.responseSet]);
  }
}

function middlewareSettings(values: FormValues): FormFields {
  switch (values.kind) {
    case "strip_prefix":
      return { prefixes: values.prefixes };
    case "add_prefix":
      return { prefix: typedText(values.prefix) };
    case "replace_path_regex":
      return {
        pattern: values.pattern,
        replacement: values.replacement,
      };
    case "preserve_host":
      return {};
    case "request_headers":
      return {
        add: headersToFields(values.requestAdd),
        set: headersToFields(values.requestSet),
        remove: values.requestRemove,
      };
    case "response_headers":
      return {
        add: headersToFields(values.responseAdd),
        set: headersToFields(values.responseSet),
        remove: values.responseRemove,
      };
  }
}

function formValuesToMiddleware(values: FormValues): FormFields {
  return {
    [identity]: values.kind,
    kind: values.kind,
    ...middlewareSettings(values),
  };
}

const MiddlewareForm: React.FC<GatewayNamedFormProps> = (props) => {
  const t = useTranslations();
  const form = useObjectForm(
    props,
    middlewareToFormValues,
    validateMiddleware,
    formValuesToMiddleware,
  );
  const { values, setField, setValues } = form;

  const updateRequestAdd = (id: string, patch: Partial<HeaderValueRow>) => {
    setValues((current) => ({
      ...current,
      requestAdd: current.requestAdd.map((header) =>
        header.id === id ? { ...header, ...patch } : header,
      ),
    }));
  };

  const updateRequestSet = (id: string, patch: Partial<HeaderValueRow>) => {
    setValues((current) => ({
      ...current,
      requestSet: current.requestSet.map((header) =>
        header.id === id ? { ...header, ...patch } : header,
      ),
    }));
  };

  const updateResponseAdd = (id: string, patch: Partial<HeaderValueRow>) => {
    setValues((current) => ({
      ...current,
      responseAdd: current.responseAdd.map((header) =>
        header.id === id ? { ...header, ...patch } : header,
      ),
    }));
  };

  const updateResponseSet = (id: string, patch: Partial<HeaderValueRow>) => {
    setValues((current) => ({
      ...current,
      responseSet: current.responseSet.map((header) =>
        header.id === id ? { ...header, ...patch } : header,
      ),
    }));
  };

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
        data={middlewareKindOptions}
        value={values.kind}
        onChange={(kind) =>
          setField("kind", (kind ?? values.kind) as MiddlewareKind)
        }
      />

      <Divider />
      {values.kind === "strip_prefix" && (
        <TagsInput
          variant="filled"
          label={t("prefixes")}
          value={values.prefixes}
          onChange={(prefixes) => setField("prefixes", prefixes)}
        />
      )}

      {values.kind === "add_prefix" && (
        <TextInput
          variant="filled"
          label={t("prefix")}
          value={values.prefix}
          onChange={(event) => setField("prefix", event.currentTarget.value)}
        />
      )}

      {values.kind === "replace_path_regex" && (
        <Stack gap="md">
          <TextInput
            variant="filled"
            label={t("pattern")}
            value={values.pattern}
            onChange={(event) => setField("pattern", event.currentTarget.value)}
          />
          <TextInput
            variant="filled"
            label={t("replacement")}
            value={values.replacement}
            onChange={(event) =>
              setField("replacement", event.currentTarget.value)
            }
          />
        </Stack>
      )}

      {values.kind === "preserve_host" && (
        <Text c="dimmed">{t("noMiddlewareSettings")}</Text>
      )}

      {values.kind === "request_headers" && (
        <Stack gap="md">
          <HeaderValueRows
            rows={values.requestAdd}
            titleKey="headersToAdd"
            onAdd={() =>
              setField("requestAdd", [...values.requestAdd, createHeader()])
            }
            onRemove={(id) =>
              setField(
                "requestAdd",
                values.requestAdd.filter((header) => header.id !== id),
              )
            }
            onUpdate={updateRequestAdd}
          />
          <HeaderValueRows
            rows={values.requestSet}
            titleKey="headersToSet"
            onAdd={() =>
              setField("requestSet", [...values.requestSet, createHeader()])
            }
            onRemove={(id) =>
              setField(
                "requestSet",
                values.requestSet.filter((header) => header.id !== id),
              )
            }
            onUpdate={updateRequestSet}
          />
          <TagsInput
            variant="filled"
            label={t("headersToRemove")}
            value={values.requestRemove}
            onChange={(remove) => setField("requestRemove", remove)}
          />
        </Stack>
      )}

      {values.kind === "response_headers" && (
        <Stack gap="md">
          <HeaderValueRows
            rows={values.responseAdd}
            titleKey="headersToAdd"
            onAdd={() =>
              setField("responseAdd", [...values.responseAdd, createHeader()])
            }
            onRemove={(id) =>
              setField(
                "responseAdd",
                values.responseAdd.filter((header) => header.id !== id),
              )
            }
            onUpdate={updateResponseAdd}
          />
          <HeaderValueRows
            rows={values.responseSet}
            titleKey="headersToSet"
            onAdd={() =>
              setField("responseSet", [...values.responseSet, createHeader()])
            }
            onRemove={(id) =>
              setField(
                "responseSet",
                values.responseSet.filter((header) => header.id !== id),
              )
            }
            onUpdate={updateResponseSet}
          />
          <TagsInput
            variant="filled"
            label={t("headersToRemove")}
            value={values.responseRemove}
            onChange={(remove) => setField("responseRemove", remove)}
          />
        </Stack>
      )}
    </GatewayEntityForm>
  );
};

export default MiddlewareForm;
