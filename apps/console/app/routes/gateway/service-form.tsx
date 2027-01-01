import { useMemo } from "react";
import {
  Divider,
  NumberInput,
  Select,
  Text,
  Textarea,
  TextInput,
} from "@mantine/core";
import { CodeBox } from "@/components";
import { useTranslations } from "@/i18n";
import type { JsonValue } from "@/services/types";
import { isRecord, stringifyJson } from "./config-utils";
import { identity, type FormFields } from "./form-edits";
import GatewayEntityForm from "./gateway-entity-form";
import {
  headersToFields,
  nameOptions,
  positiveInteger,
  validateHeaders,
  type GatewayNamedFormProps,
} from "./gateway-form-utils";
import { FieldRow, FieldRows } from "./field-rows";
import HeaderValueRows, { type HeaderValueRow } from "./header-value-rows";
import {
  isServiceKind,
  responseBodyKindOptions,
  serviceKindOptions,
  type ResponseBodyKind,
  type ServiceKind,
} from "./schema-options";
import { useObjectForm } from "./use-object-form";

interface Props extends GatewayNamedFormProps {
  serviceNames: string[];
  upstreamNames: string[];
}

interface WeightedServiceValues {
  id: string;
  name: string;
  weight: number | string;
}

interface MirrorServiceValues {
  id: string;
  service: string;
  percent: number | string;
}

interface FailoverValues {
  id: string;
  service: string;
}

interface StatusValues {
  id: string;
  status: number | string;
}

interface FormValues {
  name: string;
  kind: ServiceKind;
  upstream: string;
  weightedServices: WeightedServiceValues[];
  mirrorService: string;
  mirrors: MirrorServiceValues[];
  failoverService: string;
  failovers: FailoverValues[];
  onStatus: StatusValues[];
  directStatus: number | string;
  headers: HeaderValueRow[];
  bodyKind: ResponseBodyKind;
  bodyText: string;
  bodyJson: string;
}

interface ValidationContext {
  serviceNames: string[];
  upstreamNames: string[];
}

const weightedMax = 65_535;
let rowId = 0;

function nextRowId(prefix: string) {
  rowId += 1;
  return `${prefix}-${rowId}`;
}

function createWeightedService(
  name = "",
  weight: number | string = 100,
): WeightedServiceValues {
  return {
    id: nextRowId("weighted-service"),
    name,
    weight,
  };
}

function createMirrorService(
  service = "",
  percent: number | string = 100,
): MirrorServiceValues {
  return {
    id: nextRowId("mirror-service"),
    service,
    percent,
  };
}

function createFailover(service = ""): FailoverValues {
  return {
    id: nextRowId("failover"),
    service,
  };
}

function createStatus(status: number | string = 502): StatusValues {
  return {
    id: nextRowId("status"),
    status,
  };
}

function createHeader(name = "", value = ""): HeaderValueRow {
  return {
    id: nextRowId("header"),
    name,
    value,
  };
}

function defaultFormValues(selectedName: string): FormValues {
  return {
    name: selectedName,
    kind: "load_balancer",
    upstream: "",
    weightedServices: [createWeightedService()],
    mirrorService: "",
    mirrors: [createMirrorService()],
    failoverService: "",
    failovers: [createFailover()],
    onStatus: [],
    directStatus: 200,
    headers: [],
    bodyKind: "none",
    bodyText: "",
    bodyJson: "{}",
  };
}

function stringValue(value: JsonValue | undefined) {
  return typeof value === "string" ? value : "";
}

function numberValue(value: JsonValue | undefined, fallback: number | string) {
  return typeof value === "number" ? value : fallback;
}

function weightedServicesToForm(value: JsonValue): WeightedServiceValues[] {
  if (!Array.isArray(value)) return [];

  return value.flatMap((item) => {
    if (!isRecord(item)) return [];
    return [
      createWeightedService(
        stringValue(item.name),
        numberValue(item.weight, 100),
      ),
    ];
  });
}

function mirrorsToForm(value: JsonValue): MirrorServiceValues[] {
  if (!Array.isArray(value)) return [];

  return value.flatMap((item) => {
    if (!isRecord(item)) return [];
    return [
      createMirrorService(
        stringValue(item.service),
        numberValue(item.percent, 100),
      ),
    ];
  });
}

function failoversToForm(value: JsonValue): FailoverValues[] {
  if (!Array.isArray(value)) return [];

  return value.flatMap((item) =>
    typeof item === "string" ? [createFailover(item)] : [],
  );
}

function statusesToForm(value: JsonValue): StatusValues[] {
  if (!Array.isArray(value)) return [];

  return value.flatMap((item) =>
    typeof item === "number" ? [createStatus(item)] : [],
  );
}

function headersToForm(value: JsonValue): HeaderValueRow[] {
  if (!Array.isArray(value)) return [];

  return value.flatMap((item) => {
    if (!isRecord(item)) return [];
    return [createHeader(stringValue(item.name), stringValue(item.value))];
  });
}

function responseBodyToForm(value: JsonValue | undefined) {
  if (!isRecord(value)) {
    return {
      bodyKind: "none" as ResponseBodyKind,
      bodyText: "",
      bodyJson: "{}",
    };
  }

  if (typeof value.text === "string") {
    return {
      bodyKind: "text" as ResponseBodyKind,
      bodyText: value.text,
      bodyJson: "{}",
    };
  }

  if ("json" in value) {
    return {
      bodyKind: "json" as ResponseBodyKind,
      bodyText: "",
      bodyJson: stringifyJson(value.json),
    };
  }

  return {
    bodyKind: "none" as ResponseBodyKind,
    bodyText: "",
    bodyJson: "{}",
  };
}

function serviceToFormValues(
  selectedName: string,
  selectedValue: JsonValue | null,
): FormValues {
  const defaults = defaultFormValues(selectedName);
  if (!isRecord(selectedValue)) return defaults;

  const kind = isServiceKind(selectedValue.kind)
    ? selectedValue.kind
    : defaults.kind;
  const body = responseBodyToForm(selectedValue.body);
  const weightedServices = weightedServicesToForm(selectedValue.services);
  const mirrors = mirrorsToForm(selectedValue.mirrors);
  const failovers = failoversToForm(selectedValue.failovers);

  return {
    ...defaults,
    ...body,
    kind,
    upstream: stringValue(selectedValue.upstream),
    weightedServices: weightedServices.length
      ? weightedServices
      : defaults.weightedServices,
    mirrorService: stringValue(selectedValue.service),
    mirrors: mirrors.length ? mirrors : defaults.mirrors,
    failoverService: stringValue(selectedValue.service),
    failovers: failovers.length ? failovers : defaults.failovers,
    onStatus: statusesToForm(selectedValue.on_status),
    directStatus: numberValue(selectedValue.status, defaults.directStatus),
    headers: headersToForm(selectedValue.headers),
  };
}

function hasDuplicate(values: string[]) {
  const seen = new Set<string>();
  for (const value of values) {
    if (seen.has(value)) return true;
    seen.add(value);
  }

  return false;
}

function validateServiceReference(value: string, serviceNames: string[]) {
  if (!value) return "serviceReferenceRequired";
  if (!serviceNames.includes(value)) return "unknownServiceReference";
  return null;
}

function isHttpStatus(value: number | string) {
  return (positiveInteger(value, 599) ?? 0) >= 100;
}

function validateServiceReferences(
  names: string[],
  context: ValidationContext,
) {
  for (const name of names) {
    const errorKey = validateServiceReference(name, context.serviceNames);
    if (errorKey) return errorKey;
  }

  return null;
}

function isJson(value: string) {
  try {
    JSON.parse(value);
    return true;
  } catch {
    return false;
  }
}

function validateService(values: FormValues, context: ValidationContext) {
  switch (values.kind) {
    case "load_balancer":
      if (!values.upstream) return "upstreamRequired";
      return context.upstreamNames.includes(values.upstream)
        ? null
        : "unknownUpstreamReference";
    case "weighted": {
      const names = values.weightedServices.map((service) => service.name);
      if (names.length === 0) return "weightedServicesRequired";
      const referenceError = validateServiceReferences(names, context);
      if (referenceError) return referenceError;
      if (
        values.weightedServices.some(
          (service) => !positiveInteger(service.weight, weightedMax),
        )
      ) {
        return "invalidServiceWeight";
      }
      return hasDuplicate(names) ? "duplicateServiceReference" : null;
    }
    case "mirror": {
      const names = values.mirrors.map((mirror) => mirror.service);
      if (names.length === 0) return "mirrorsRequired";
      const referenceError = validateServiceReferences(
        [values.mirrorService, ...names],
        context,
      );
      if (referenceError) return referenceError;
      if (
        values.mirrors.some((mirror) => !positiveInteger(mirror.percent, 100))
      ) {
        return "invalidMirrorPercent";
      }
      return hasDuplicate(names) ? "duplicateServiceReference" : null;
    }
    case "failover": {
      const names = values.failovers.map((failover) => failover.service);
      if (names.length === 0) return "failoversRequired";
      const referenceError = validateServiceReferences(
        [values.failoverService, ...names],
        context,
      );
      if (referenceError) return referenceError;
      if (hasDuplicate(names)) return "duplicateServiceReference";

      const statuses = values.onStatus.map((row) => row.status);
      if (!statuses.every(isHttpStatus)) return "invalidHttpStatus";
      return hasDuplicate(statuses.map(String)) ? "duplicateStatusCode" : null;
    }
    case "direct_response":
      if (!isHttpStatus(values.directStatus)) return "invalidHttpStatus";
      return (
        validateHeaders(values.headers) ??
        (values.bodyKind === "json" && !isJson(values.bodyJson)
          ? "invalidJson"
          : null)
      );
  }
}

function responseBody(values: FormValues): FormFields | null {
  switch (values.bodyKind) {
    case "none":
      return null;
    case "text":
      return { text: values.bodyText };
    case "json":
      return { json: JSON.parse(values.bodyJson) as JsonValue };
  }
}

function serviceSettings(values: FormValues): FormFields {
  switch (values.kind) {
    case "load_balancer":
      return { upstream: values.upstream };
    case "weighted":
      return {
        services: values.weightedServices.map(({ id, name, weight }) => ({
          [identity]: id,
          name,
          weight: Number(weight),
        })),
      };
    case "mirror":
      return {
        service: values.mirrorService,
        mirrors: values.mirrors.map(({ id, service, percent }) => ({
          [identity]: id,
          service,
          percent: Number(percent),
        })),
      };
    case "failover":
      return {
        service: values.failoverService,
        failovers: values.failovers.map((failover) => failover.service),
        on_status: values.onStatus.map((row) => Number(row.status)),
      };
    case "direct_response":
      return {
        status: Number(values.directStatus),
        headers: headersToFields(values.headers),
        body: responseBody(values),
      };
  }
}

function formValuesToService(values: FormValues): FormFields {
  return {
    [identity]: values.kind,
    kind: values.kind,
    ...serviceSettings(values),
  };
}

const ServiceForm: React.FC<Props> = (props) => {
  const { selectedName, serviceNames, upstreamNames } = props;
  const t = useTranslations();
  const availableServiceNames = useMemo(
    () => serviceNames.filter((name) => name !== selectedName),
    [selectedName, serviceNames],
  );
  const form = useObjectForm(
    props,
    serviceToFormValues,
    (values) =>
      validateService(values, {
        serviceNames: availableServiceNames,
        upstreamNames,
      }),
    formValuesToService,
  );
  const { values, setField, setValues } = form;
  const upstreamOptions = useMemo(
    () => nameOptions(upstreamNames),
    [upstreamNames],
  );
  const serviceOptions = useMemo(
    () => nameOptions(availableServiceNames),
    [availableServiceNames],
  );

  const updateWeightedService = (
    id: string,
    patch: Partial<WeightedServiceValues>,
  ) => {
    setValues((current) => ({
      ...current,
      weightedServices: current.weightedServices.map((service) =>
        service.id === id ? { ...service, ...patch } : service,
      ),
    }));
  };

  const removeWeightedService = (id: string) => {
    setValues((current) => ({
      ...current,
      weightedServices: current.weightedServices.filter(
        (service) => service.id !== id,
      ),
    }));
  };

  const updateMirror = (id: string, patch: Partial<MirrorServiceValues>) => {
    setValues((current) => ({
      ...current,
      mirrors: current.mirrors.map((mirror) =>
        mirror.id === id ? { ...mirror, ...patch } : mirror,
      ),
    }));
  };

  const removeMirror = (id: string) => {
    setValues((current) => ({
      ...current,
      mirrors: current.mirrors.filter((mirror) => mirror.id !== id),
    }));
  };

  const updateFailover = (id: string, patch: Partial<FailoverValues>) => {
    setValues((current) => ({
      ...current,
      failovers: current.failovers.map((failover) =>
        failover.id === id ? { ...failover, ...patch } : failover,
      ),
    }));
  };

  const removeFailover = (id: string) => {
    setValues((current) => ({
      ...current,
      failovers: current.failovers.filter((failover) => failover.id !== id),
    }));
  };

  const updateStatus = (id: string, patch: Partial<StatusValues>) => {
    setValues((current) => ({
      ...current,
      onStatus: current.onStatus.map((status) =>
        status.id === id ? { ...status, ...patch } : status,
      ),
    }));
  };

  const removeStatus = (id: string) => {
    setValues((current) => ({
      ...current,
      onStatus: current.onStatus.filter((status) => status.id !== id),
    }));
  };

  const updateHeader = (id: string, patch: Partial<HeaderValueRow>) => {
    setValues((current) => ({
      ...current,
      headers: current.headers.map((header) =>
        header.id === id ? { ...header, ...patch } : header,
      ),
    }));
  };

  const removeHeader = (id: string) => {
    setValues((current) => ({
      ...current,
      headers: current.headers.filter((header) => header.id !== id),
    }));
  };

  const jsonBody =
    values.kind === "direct_response" && values.bodyKind === "json";

  return (
    <GatewayEntityForm
      form={form}
      panel={props}
      editor={
        jsonBody
          ? {
              label: t("responseBody"),
              errorKey: "invalidJson",
              content: (
                <CodeBox
                  value={values.bodyJson}
                  onChange={(value) => setField("bodyJson", value)}
                />
              ),
            }
          : undefined
      }
    >
      <TextInput
        variant="filled"
        label={t("name")}
        value={values.name}
        onChange={(event) => setField("name", event.currentTarget.value)}
      />
      <Select
        allowDeselect={false}
        variant="filled"
        label={t("kind")}
        data={serviceKindOptions}
        value={values.kind}
        onChange={(value) =>
          setField("kind", (value ?? values.kind) as ServiceKind)
        }
      />

      <Divider />

      {values.kind === "load_balancer" && (
        <Select
          searchable
          variant="filled"
          label={t("upstream")}
          placeholder={t("selectUpstream")}
          data={upstreamOptions}
          value={values.upstream || null}
          onChange={(value) => setField("upstream", value ?? "")}
        />
      )}

      {values.kind === "weighted" && (
        <FieldRows
          addLabel={t("addService")}
          title={t("weightedServices")}
          onAdd={() =>
            setField("weightedServices", [
              ...values.weightedServices,
              createWeightedService(),
            ])
          }
        >
          {values.weightedServices.map((service) => (
            <FieldRow
              key={service.id}
              removeDisabled={values.weightedServices.length === 1}
              onRemove={() => removeWeightedService(service.id)}
            >
              <Select
                searchable
                variant="filled"
                style={{ flex: 1 }}
                label={t("service")}
                data={serviceOptions}
                value={service.name || null}
                onChange={(name) =>
                  updateWeightedService(service.id, { name: name ?? "" })
                }
              />
              <NumberInput
                step={1}
                min={1}
                max={weightedMax}
                w={80}
                allowDecimal={false}
                variant="filled"
                label={t("weight")}
                value={service.weight}
                onChange={(weight) =>
                  updateWeightedService(service.id, { weight })
                }
              />
            </FieldRow>
          ))}
        </FieldRows>
      )}

      {values.kind === "mirror" && (
        <>
          <Select
            searchable
            variant="filled"
            label={t("primaryService")}
            data={serviceOptions}
            value={values.mirrorService || null}
            onChange={(service) => setField("mirrorService", service ?? "")}
          />
          <FieldRows
            addLabel={t("addMirror")}
            title={t("mirrorServices")}
            onAdd={() =>
              setField("mirrors", [...values.mirrors, createMirrorService()])
            }
          >
            {values.mirrors.map((mirror) => (
              <FieldRow
                key={mirror.id}
                removeDisabled={values.mirrors.length === 1}
                onRemove={() => removeMirror(mirror.id)}
              >
                <Select
                  searchable
                  style={{ flex: 1 }}
                  variant="filled"
                  label={t("service")}
                  data={serviceOptions}
                  value={mirror.service || null}
                  onChange={(service) =>
                    updateMirror(mirror.id, { service: service ?? "" })
                  }
                />
                <NumberInput
                  min={1}
                  max={100}
                  step={1}
                  w={80}
                  allowDecimal={false}
                  variant="filled"
                  label={t("percent")}
                  value={mirror.percent}
                  onChange={(percent) => updateMirror(mirror.id, { percent })}
                />
              </FieldRow>
            ))}
          </FieldRows>
        </>
      )}

      {values.kind === "failover" && (
        <>
          <Text c="dimmed">{t("failoverReplayDescription")}</Text>
          <Select
            searchable
            variant="filled"
            label={t("primaryService")}
            data={serviceOptions}
            value={values.failoverService || null}
            onChange={(service) => setField("failoverService", service ?? "")}
          />
          <FieldRows
            addLabel={t("addFailover")}
            title={t("failoverServices")}
            onAdd={() =>
              setField("failovers", [...values.failovers, createFailover()])
            }
          >
            {values.failovers.map((failover) => (
              <FieldRow
                key={failover.id}
                removeDisabled={values.failovers.length === 1}
                onRemove={() => removeFailover(failover.id)}
              >
                <Select
                  searchable
                  variant="filled"
                  label={t("service")}
                  data={serviceOptions}
                  value={failover.service || null}
                  onChange={(service) =>
                    updateFailover(failover.id, { service: service ?? "" })
                  }
                  style={{ flex: 1 }}
                />
              </FieldRow>
            ))}
          </FieldRows>

          <Divider />

          <FieldRows
            addLabel={t("addStatusCode")}
            title={t("failoverStatusCodes")}
            onAdd={() =>
              setField("onStatus", [...values.onStatus, createStatus()])
            }
          >
            {values.onStatus.length === 0 && (
              <Text c="dimmed">{t("allTransportErrors")}</Text>
            )}
            {values.onStatus.map((status) => (
              <FieldRow
                key={status.id}
                onRemove={() => removeStatus(status.id)}
              >
                <NumberInput
                  min={100}
                  max={599}
                  step={1}
                  allowDecimal={false}
                  variant="filled"
                  label={t("statusCode")}
                  value={status.status}
                  onChange={(value) =>
                    updateStatus(status.id, { status: value })
                  }
                  style={{ flex: 1 }}
                />
              </FieldRow>
            ))}
          </FieldRows>
        </>
      )}

      {values.kind === "direct_response" && (
        <>
          <NumberInput
            min={100}
            max={599}
            step={1}
            allowDecimal={false}
            variant="filled"
            label={t("statusCode")}
            value={values.directStatus}
            onChange={(status) => setField("directStatus", status)}
          />

          <HeaderValueRows
            rows={values.headers}
            titleKey="headers"
            onAdd={() =>
              setField("headers", [...values.headers, createHeader()])
            }
            onRemove={removeHeader}
            onUpdate={updateHeader}
          />

          <Divider />

          <Select
            allowDeselect={false}
            variant="filled"
            label={t("responseBody")}
            data={responseBodyKindOptions}
            value={values.bodyKind}
            onChange={(kind) =>
              setField(
                "bodyKind",
                (kind ?? values.bodyKind) as ResponseBodyKind,
              )
            }
          />
          {values.bodyKind === "text" && (
            <Textarea
              autosize
              minRows={3}
              variant="filled"
              aria-label={t("responseBody")}
              value={values.bodyText}
              onChange={(event) =>
                setField("bodyText", event.currentTarget.value)
              }
            />
          )}
        </>
      )}
    </GatewayEntityForm>
  );
};

export default ServiceForm;
