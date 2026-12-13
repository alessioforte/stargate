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
import { isRecord, stringifyJson, type JsonRecord } from "./config-utils";
import GatewayEntityForm from "./gateway-entity-form";
import {
  nameOptions,
  positiveInteger,
  type BuildResult,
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

interface BuildContext {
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

function validHttpStatus(value: number | string) {
  const status = positiveInteger(value, 599);
  return status && status >= 100 ? status : null;
}

function formValuesToService(
  values: FormValues,
  context: BuildContext,
): BuildResult {
  switch (values.kind) {
    case "load_balancer": {
      if (!values.upstream)
        return { errorKey: "upstreamRequired", value: null };
      if (!context.upstreamNames.includes(values.upstream)) {
        return { errorKey: "unknownUpstreamReference", value: null };
      }

      return {
        errorKey: null,
        value: {
          kind: "load_balancer",
          upstream: values.upstream,
        },
      };
    }
    case "weighted": {
      if (values.weightedServices.length === 0) {
        return { errorKey: "weightedServicesRequired", value: null };
      }

      const services: JsonRecord[] = [];
      for (const row of values.weightedServices) {
        const name = row.name.trim();
        const referenceError = validateServiceReference(
          name,
          context.serviceNames,
        );
        if (referenceError) return { errorKey: referenceError, value: null };

        const weight = positiveInteger(row.weight, weightedMax);
        if (!weight) return { errorKey: "invalidServiceWeight", value: null };
        services.push({ name, weight });
      }

      if (hasDuplicate(services.map((service) => String(service.name)))) {
        return { errorKey: "duplicateServiceReference", value: null };
      }

      return {
        errorKey: null,
        value: {
          kind: "weighted",
          services,
        },
      };
    }
    case "mirror": {
      const primary = values.mirrorService.trim();
      const primaryError = validateServiceReference(
        primary,
        context.serviceNames,
      );
      if (primaryError) return { errorKey: primaryError, value: null };
      if (values.mirrors.length === 0) {
        return { errorKey: "mirrorsRequired", value: null };
      }

      const mirrors: JsonRecord[] = [];
      for (const row of values.mirrors) {
        const service = row.service.trim();
        const referenceError = validateServiceReference(
          service,
          context.serviceNames,
        );
        if (referenceError) return { errorKey: referenceError, value: null };

        const percent = positiveInteger(row.percent, 100);
        if (!percent) return { errorKey: "invalidMirrorPercent", value: null };
        mirrors.push({ service, percent });
      }

      if (hasDuplicate(mirrors.map((mirror) => String(mirror.service)))) {
        return { errorKey: "duplicateServiceReference", value: null };
      }

      return {
        errorKey: null,
        value: {
          kind: "mirror",
          service: primary,
          mirrors,
        },
      };
    }
    case "failover": {
      const primary = values.failoverService.trim();
      const primaryError = validateServiceReference(
        primary,
        context.serviceNames,
      );
      if (primaryError) return { errorKey: primaryError, value: null };
      if (values.failovers.length === 0) {
        return { errorKey: "failoversRequired", value: null };
      }

      const failovers: string[] = [];
      for (const row of values.failovers) {
        const service = row.service.trim();
        const referenceError = validateServiceReference(
          service,
          context.serviceNames,
        );
        if (referenceError) return { errorKey: referenceError, value: null };
        failovers.push(service);
      }

      if (hasDuplicate(failovers)) {
        return { errorKey: "duplicateServiceReference", value: null };
      }

      const onStatus: number[] = [];
      for (const row of values.onStatus) {
        const status = validHttpStatus(row.status);
        if (!status) return { errorKey: "invalidHttpStatus", value: null };
        onStatus.push(status);
      }

      if (hasDuplicate(onStatus.map(String))) {
        return { errorKey: "duplicateStatusCode", value: null };
      }

      return {
        errorKey: null,
        value: {
          kind: "failover",
          service: primary,
          failovers,
          on_status: onStatus,
        },
      };
    }
    case "direct_response": {
      const status = validHttpStatus(values.directStatus);
      if (!status) return { errorKey: "invalidHttpStatus", value: null };

      const headers: JsonRecord[] = [];
      for (const row of values.headers) {
        const name = row.name.trim();
        if (!name && !row.value.trim()) continue;
        if (!name) return { errorKey: "headerNameRequired", value: null };
        headers.push({ name, value: row.value });
      }

      const service: JsonRecord = {
        kind: "direct_response",
        status,
        headers,
      };

      if (values.bodyKind === "text") {
        service.body = { text: values.bodyText };
      }

      if (values.bodyKind === "json") {
        try {
          service.body = { json: JSON.parse(values.bodyJson) as JsonValue };
        } catch {
          return { errorKey: "invalidJson", value: null };
        }
      }

      return { errorKey: null, value: service };
    }
  }
}

const ServiceForm: React.FC<Props> = (props) => {
  const { selectedName, serviceNames, upstreamNames } = props;
  const t = useTranslations();
  const availableServiceNames = useMemo(
    () => serviceNames.filter((name) => name !== selectedName),
    [selectedName, serviceNames],
  );
  const form = useObjectForm(props, serviceToFormValues, (values) =>
    formValuesToService(values, {
      serviceNames: availableServiceNames,
      upstreamNames,
    }),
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
        id="gateway-service-kind"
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
            id="gateway-service-body-kind"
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
