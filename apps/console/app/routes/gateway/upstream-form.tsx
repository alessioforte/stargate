import {
  Checkbox,
  Divider,
  Group,
  NumberInput,
  Select,
  Stack,
  Switch,
  Text,
  TextInput,
} from "@mantine/core";
import { useTranslations } from "@/i18n";
import type { JsonValue } from "@/services/types";
import { isRecord, type JsonRecord } from "./config-utils";
import GatewayEntityForm from "./gateway-entity-form";
import {
  optionalPositiveInteger,
  type BuildResult,
  type GatewayNamedFormProps,
} from "./gateway-form-utils";
import { FieldRow, FieldRows } from "./field-rows";
import {
  isLoadBalancerStrategy,
  isUpstreamProtocol,
  loadBalancerStrategyOptions,
  probeProtocolOptions,
  upstreamProtocolOptions,
  type LoadBalancerStrategy,
  type UpstreamProtocol,
} from "./schema-options";
import { useObjectForm } from "./use-object-form";

interface TargetValues {
  id: string;
  url: string;
  weight: number | string;
}

interface FormValues {
  name: string;
  targets: TargetValues[];
  loadBalancerStrategy: LoadBalancerStrategy;
  livenessEnabled: boolean;
  livenessProtocol: "http" | "grpc";
  livenessService: string;
  livenessPath: string;
  livenessInterval: string;
  livenessTimeout: string;
  circuitBreakerEnabled: boolean;
  failThreshold: number | string;
  cooldown: string;
  transportEnabled: boolean;
  connectTimeout: string;
  protocols: UpstreamProtocol[];
  internalContextEnabled: boolean;
  audience: string;
  forwardCredentials: boolean;
}

const targetWeightMax = 65_535;
let targetId = 0;

const defaultValues: FormValues = {
  name: "",
  targets: [],
  loadBalancerStrategy: "round_robin",
  livenessEnabled: false,
  livenessProtocol: "http",
  livenessService: "",
  livenessPath: "/health",
  livenessInterval: "",
  livenessTimeout: "",
  circuitBreakerEnabled: false,
  failThreshold: 3,
  cooldown: "30s",
  transportEnabled: false,
  connectTimeout: "",
  protocols: [],
  internalContextEnabled: false,
  audience: "",
  forwardCredentials: false,
};

function createTarget(
  url = "http://localhost:8080",
  weight: number | string = "",
) {
  targetId += 1;
  return {
    id: `target-${targetId}`,
    url,
    weight,
  };
}

function targetToFormValues(target: JsonValue): TargetValues | null {
  if (!isRecord(target)) return null;

  return createTarget(
    typeof target.url === "string" ? target.url : "",
    typeof target.weight === "number" ? target.weight : "",
  );
}

function getString(value: JsonValue | undefined, fallback = "") {
  return typeof value === "string" ? value : fallback;
}

function upstreamToFormValues(
  selectedName: string,
  selectedValue: JsonValue | null,
): FormValues {
  if (!isRecord(selectedValue)) {
    return {
      ...defaultValues,
      name: selectedName,
      targets: [createTarget()],
    };
  }

  const loadBalancer = isRecord(selectedValue.load_balancer)
    ? selectedValue.load_balancer
    : {};
  const livenessProbe = isRecord(loadBalancer.liveness_probe)
    ? loadBalancer.liveness_probe
    : null;
  const circuitBreaker = isRecord(loadBalancer.circuit_breaker)
    ? loadBalancer.circuit_breaker
    : null;
  const transport = isRecord(selectedValue.transport)
    ? selectedValue.transport
    : null;
  const targets = Array.isArray(selectedValue.targets)
    ? selectedValue.targets.flatMap((target) => {
        const targetValues = targetToFormValues(target);
        return targetValues ? [targetValues] : [];
      })
    : [];

  const internalContext = isRecord(selectedValue.internal_context)
    ? selectedValue.internal_context
    : null;

  return {
    ...defaultValues,
    name: selectedName,
    targets: targets.length ? targets : [createTarget()],
    loadBalancerStrategy: isLoadBalancerStrategy(loadBalancer.strategy)
      ? loadBalancer.strategy
      : defaultValues.loadBalancerStrategy,
    livenessEnabled: Boolean(livenessProbe),
    livenessProtocol: livenessProbe?.protocol === "grpc" ? "grpc" : "http",
    livenessService: livenessProbe ? getString(livenessProbe.service) : "",
    livenessPath: livenessProbe
      ? getString(livenessProbe.path, defaultValues.livenessPath)
      : defaultValues.livenessPath,
    livenessInterval: livenessProbe
      ? getString(livenessProbe.interval)
      : defaultValues.livenessInterval,
    livenessTimeout: livenessProbe
      ? getString(livenessProbe.timeout)
      : defaultValues.livenessTimeout,
    circuitBreakerEnabled: Boolean(circuitBreaker),
    failThreshold:
      circuitBreaker && typeof circuitBreaker.fail_threshold === "number"
        ? circuitBreaker.fail_threshold
        : defaultValues.failThreshold,
    cooldown: circuitBreaker
      ? getString(circuitBreaker.cooldown, defaultValues.cooldown)
      : defaultValues.cooldown,
    transportEnabled: Boolean(transport),
    connectTimeout: transport
      ? getString(transport.connect_timeout)
      : defaultValues.connectTimeout,
    protocols:
      transport && Array.isArray(transport.protocols)
        ? transport.protocols.filter(isUpstreamProtocol)
        : defaultValues.protocols,
    internalContextEnabled: Boolean(internalContext),
    audience: internalContext
      ? getString(internalContext.audience)
      : defaultValues.audience,
    forwardCredentials: selectedValue.forward_credentials === true,
  };
}

function isHttpTargetUrl(value: string) {
  try {
    const url = new URL(value);
    return url.protocol === "http:" || url.protocol === "https:";
  } catch {
    return false;
  }
}

function formValuesToUpstream(values: FormValues): BuildResult {
  if (values.forwardCredentials && values.internalContextEnabled) {
    return { errorKey: "forwardCredentialsConflict", value: null };
  }
  if (values.targets.length === 0) {
    return { errorKey: "targetRequired", value: null };
  }

  const targets: JsonRecord[] = [];
  for (const target of values.targets) {
    const url = target.url.trim();
    if (!url) return { errorKey: "targetUrlRequired", value: null };
    if (!isHttpTargetUrl(url))
      return { errorKey: "invalidTargetUrl", value: null };

    const weight = optionalPositiveInteger(target.weight, targetWeightMax);
    if (weight === null) {
      return { errorKey: "invalidTargetWeight", value: null };
    }

    const nextTarget: JsonRecord = { url };
    if (weight !== undefined) nextTarget.weight = weight;
    targets.push(nextTarget);
  }

  const loadBalancer: JsonRecord = {
    strategy: values.loadBalancerStrategy,
  };

  if (values.livenessEnabled) {
    const path = values.livenessPath.trim();
    if (values.livenessProtocol === "http" && !path)
      return { errorKey: "livenessPathRequired", value: null };
    if (
      values.livenessProtocol === "grpc" &&
      values.transportEnabled &&
      values.protocols.length > 0 &&
      !values.protocols.includes("http2")
    ) {
      return { errorKey: "grpcProbeRequiresHttp2", value: null };
    }

    const livenessProbe: JsonRecord = { protocol: values.livenessProtocol };
    if (values.livenessProtocol === "http") livenessProbe.path = path;
    else if (values.livenessService.trim())
      livenessProbe.service = values.livenessService.trim();
    const interval = values.livenessInterval.trim();
    const timeout = values.livenessTimeout.trim();
    if (interval) livenessProbe.interval = interval;
    if (timeout) livenessProbe.timeout = timeout;
    loadBalancer.liveness_probe = livenessProbe;
  }

  if (values.circuitBreakerEnabled) {
    const failThreshold = optionalPositiveInteger(values.failThreshold);
    if (failThreshold === null) {
      return { errorKey: "invalidCircuitBreakerConfig", value: null };
    }

    const circuitBreaker: JsonRecord = {};
    if (failThreshold !== undefined) {
      circuitBreaker.fail_threshold = failThreshold;
    }

    const cooldown = values.cooldown.trim();
    if (cooldown) circuitBreaker.cooldown = cooldown;
    loadBalancer.circuit_breaker = circuitBreaker;
  }

  const upstream: JsonRecord = {
    targets,
    load_balancer: loadBalancer,
  };
  if (values.forwardCredentials) upstream.forward_credentials = true;

  if (values.transportEnabled) {
    const transport: JsonRecord = {
      protocols: values.protocols,
    };
    const connectTimeout = values.connectTimeout.trim();
    if (connectTimeout) transport.connect_timeout = connectTimeout;
    upstream.transport = transport;
  }

  if (values.internalContextEnabled) {
    const audience = values.audience.trim();
    if (!audience) return { errorKey: "audienceRequired", value: null };
    upstream.internal_context = { audience };
  }

  return { errorKey: null, value: upstream };
}

const UpstreamForm: React.FC<GatewayNamedFormProps> = (props) => {
  const t = useTranslations();
  const form = useObjectForm(props, upstreamToFormValues, formValuesToUpstream);
  const { values, setField, setValues } = form;

  const updateTarget = (id: string, patch: Partial<TargetValues>) => {
    setValues((current) => ({
      ...current,
      targets: current.targets.map((target) =>
        target.id === id ? { ...target, ...patch } : target,
      ),
    }));
  };

  const removeTarget = (id: string) => {
    setValues((current) => ({
      ...current,
      targets: current.targets.filter((target) => target.id !== id),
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

      <FieldRows
        addLabel={t("addTarget")}
        title={t("targets")}
        onAdd={() => setField("targets", [...values.targets, createTarget()])}
      >
        {values.targets.map((target, index) => (
          <FieldRow
            key={target.id}
            removeDisabled={values.targets.length === 1}
            onRemove={() => removeTarget(target.id)}
          >
            <TextInput
              style={{ flex: 1 }}
              variant="filled"
              label={`${t("targetUrl")} ${index + 1}`}
              value={target.url}
              onChange={(event) =>
                updateTarget(target.id, { url: event.currentTarget.value })
              }
            />
            <NumberInput
              step={1}
              min={1}
              w={80}
              max={targetWeightMax}
              allowDecimal={false}
              variant="filled"
              label={t("weight")}
              value={target.weight}
              onChange={(weight) => updateTarget(target.id, { weight })}
            />
          </FieldRow>
        ))}
      </FieldRows>

      <Divider />

      <Stack gap="md">
        <Text fw={600}>{t("loadBalancer")}</Text>
        <Select
          allowDeselect={false}
          variant="filled"
          label={t("strategy")}
          data={loadBalancerStrategyOptions}
          value={values.loadBalancerStrategy}
          onChange={(value) =>
            setField(
              "loadBalancerStrategy",
              (value ?? values.loadBalancerStrategy) as LoadBalancerStrategy,
            )
          }
        />
      </Stack>

      <Divider />

      <Stack gap="md">
        <Switch
          label={t("enableLivenessProbe")}
          checked={values.livenessEnabled}
          onChange={(event) =>
            setField("livenessEnabled", event.currentTarget.checked)
          }
        />
        {values.livenessEnabled && (
          <>
            <Select
              variant="filled"
              label={t("probeProtocol")}
              data={probeProtocolOptions}
              value={values.livenessProtocol}
              onChange={(value) =>
                setField("livenessProtocol", value === "grpc" ? "grpc" : "http")
              }
            />
            {values.livenessProtocol === "http" ? (
              <TextInput
                variant="filled"
                label={t("probePath")}
                value={values.livenessPath}
                onChange={(event) =>
                  setField("livenessPath", event.currentTarget.value)
                }
              />
            ) : (
              <TextInput
                variant="filled"
                label={t("grpcProbeService")}
                value={values.livenessService}
                onChange={(event) =>
                  setField("livenessService", event.currentTarget.value)
                }
              />
            )}
            <Group grow align="flex-start">
              <TextInput
                variant="filled"
                label={t("interval")}
                value={values.livenessInterval}
                onChange={(event) =>
                  setField("livenessInterval", event.currentTarget.value)
                }
              />
              <TextInput
                variant="filled"
                label={t("timeout")}
                value={values.livenessTimeout}
                onChange={(event) =>
                  setField("livenessTimeout", event.currentTarget.value)
                }
              />
            </Group>
          </>
        )}
      </Stack>

      <Divider />

      <Stack gap="md">
        <Switch
          label={t("enableCircuitBreaker")}
          checked={values.circuitBreakerEnabled}
          onChange={(event) =>
            setField("circuitBreakerEnabled", event.currentTarget.checked)
          }
        />
        {values.circuitBreakerEnabled && (
          <Group grow align="flex-start">
            <NumberInput
              min={1}
              step={1}
              allowDecimal={false}
              variant="filled"
              label={t("failThreshold")}
              value={values.failThreshold}
              onChange={(value) => setField("failThreshold", value)}
            />
            <TextInput
              variant="filled"
              label={t("cooldown")}
              value={values.cooldown}
              onChange={(event) =>
                setField("cooldown", event.currentTarget.value)
              }
            />
          </Group>
        )}
      </Stack>

      <Divider />

      <Stack gap="md">
        <Switch
          label={t("enableTransport")}
          checked={values.transportEnabled}
          onChange={(event) =>
            setField("transportEnabled", event.currentTarget.checked)
          }
        />
        {values.transportEnabled && (
          <>
            <TextInput
              variant="filled"
              label={t("connectTimeout")}
              value={values.connectTimeout}
              onChange={(event) =>
                setField("connectTimeout", event.currentTarget.value)
              }
            />
            <Checkbox.Group
              label={t("protocols")}
              value={values.protocols}
              onChange={(protocols) =>
                setField("protocols", protocols.filter(isUpstreamProtocol))
              }
            >
              <Group mt="xs">
                {upstreamProtocolOptions.map((protocol) => (
                  <Checkbox
                    key={protocol.value}
                    value={protocol.value}
                    label={protocol.label}
                  />
                ))}
              </Group>
            </Checkbox.Group>
          </>
        )}
      </Stack>

      <Divider />

      <Stack gap="md">
        <Switch
          label={t("forwardCredentials")}
          description={t("forwardCredentialsDescription")}
          checked={values.forwardCredentials}
          onChange={(event) =>
            setField("forwardCredentials", event.currentTarget.checked)
          }
        />
        <Switch
          label={t("enableInternalContext")}
          checked={values.internalContextEnabled}
          onChange={(event) =>
            setField("internalContextEnabled", event.currentTarget.checked)
          }
        />
        {values.internalContextEnabled && (
          <TextInput
            variant="filled"
            label={t("audience")}
            placeholder="urn:stargate:service:orders"
            value={values.audience}
            onChange={(event) =>
              setField("audience", event.currentTarget.value)
            }
          />
        )}
      </Stack>
    </GatewayEntityForm>
  );
};

export default UpstreamForm;
