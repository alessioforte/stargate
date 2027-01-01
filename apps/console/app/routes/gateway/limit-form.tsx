import { Group, NumberInput, Select, Stack, TextInput } from "@mantine/core";
import { useTranslations } from "@/i18n";
import type { JsonValue } from "@/services/types";
import { isRecord } from "./config-utils";
import {
  identity,
  optionalNumber,
  typedText,
  type FormFields,
} from "./form-edits";
import GatewayEntityForm from "./gateway-entity-form";
import {
  optionalPositiveInteger,
  positiveInteger,
  type GatewayNamedFormProps,
} from "./gateway-form-utils";
import {
  isCalendarPeriod,
  isLimitPeriod,
  isLimitStrategy,
  limitPeriodOptions,
  limitStrategyOptions,
  type LimitPeriod,
  type LimitStrategy,
} from "./schema-options";
import { useObjectForm } from "./use-object-form";

interface FormValues {
  name: string;
  strategy: LimitStrategy;
  maxBurst: number | string;
  replenishOnePer: string;
  capacity: number | string;
  refillRate: number | string;
  limit: number | string;
  period: LimitPeriod;
  timezone: string;
  anchorDay: number | string;
}

const defaultValues: FormValues = {
  name: "",
  strategy: "gcra",
  maxBurst: 100,
  replenishOnePer: "1s",
  capacity: 100,
  refillRate: 10,
  limit: 1000,
  period: "day",
  timezone: "UTC",
  anchorDay: "",
};

function limitToFormValues(
  selectedName: string,
  selectedValue: JsonValue | null,
): FormValues {
  if (!isRecord(selectedValue)) {
    return { ...defaultValues, name: selectedName };
  }

  const params = isRecord(selectedValue.params) ? selectedValue.params : {};
  const strategy = isLimitStrategy(selectedValue.strategy)
    ? selectedValue.strategy
    : "gcra";

  return {
    ...defaultValues,
    name: selectedName,
    strategy,
    maxBurst:
      typeof params.max_burst === "number"
        ? params.max_burst
        : defaultValues.maxBurst,
    replenishOnePer:
      typeof params.replenish_1_per === "string"
        ? params.replenish_1_per
        : defaultValues.replenishOnePer,
    capacity:
      typeof params.capacity === "number"
        ? params.capacity
        : defaultValues.capacity,
    refillRate:
      typeof params.refill_rate === "number"
        ? params.refill_rate
        : defaultValues.refillRate,
    limit:
      typeof params.limit === "number" ? params.limit : defaultValues.limit,
    period: isLimitPeriod(params.period) ? params.period : defaultValues.period,
    timezone:
      typeof params.timezone === "string"
        ? params.timezone
        : defaultValues.timezone,
    anchorDay:
      typeof params.anchor_day === "number"
        ? params.anchor_day
        : defaultValues.anchorDay,
  };
}

function isValidLimit(values: FormValues) {
  switch (values.strategy) {
    case "gcra":
      return Boolean(
        positiveInteger(values.maxBurst) && values.replenishOnePer.trim(),
      );
    case "token_bucket":
      return Boolean(
        positiveInteger(values.capacity) && positiveInteger(values.refillRate),
      );
    case "quota_tracker":
      if (!positiveInteger(values.limit)) return false;
      if (!isCalendarPeriod(values.period)) return true;
      if (!values.timezone.trim()) return false;
      return (
        values.period !== "month" ||
        optionalPositiveInteger(values.anchorDay, 28) !== null
      );
  }
}

function validateLimit(values: FormValues) {
  return isValidLimit(values) ? null : "invalidLimitConfig";
}

function limitParams(values: FormValues): FormFields {
  switch (values.strategy) {
    case "gcra":
      return {
        max_burst: Number(values.maxBurst),
        replenish_1_per: typedText(values.replenishOnePer),
      };
    case "token_bucket":
      return {
        capacity: Number(values.capacity),
        refill_rate: Number(values.refillRate),
      };
    case "quota_tracker":
      return {
        limit: Number(values.limit),
        period: values.period,
        timezone: isCalendarPeriod(values.period)
          ? typedText(values.timezone)
          : undefined,
        anchor_day:
          values.period === "month"
            ? optionalNumber(values.anchorDay)
            : undefined,
      };
  }
}

function formValuesToLimit(values: FormValues): FormFields {
  return {
    [identity]: values.strategy,
    strategy: values.strategy,
    params: limitParams(values),
  };
}

const LimitForm: React.FC<GatewayNamedFormProps> = (props) => {
  const t = useTranslations();
  const form = useObjectForm(
    props,
    limitToFormValues,
    validateLimit,
    formValuesToLimit,
  );
  const { values, setField } = form;

  return (
    <GatewayEntityForm form={form} panel={props}>
      <TextInput
        variant="filled"
        label={t("name")}
        value={values.name}
        onChange={(event) => setField("name", event.currentTarget.value)}
      />
      <Select
        withAlignedLabels
        allowDeselect={false}
        variant="filled"
        label={t("strategy")}
        data={limitStrategyOptions}
        value={values.strategy}
        onChange={(value) =>
          setField("strategy", (value ?? values.strategy) as LimitStrategy)
        }
      />

      {values.strategy === "gcra" && (
        <Group grow align="flex-start">
          <NumberInput
            min={1}
            step={1}
            allowDecimal={false}
            variant="filled"
            label={t("maxBurst")}
            value={values.maxBurst}
            onChange={(value) => setField("maxBurst", value)}
          />
          <TextInput
            variant="filled"
            label={t("replenishOnePer")}
            value={values.replenishOnePer}
            onChange={(event) =>
              setField("replenishOnePer", event.currentTarget.value)
            }
          />
        </Group>
      )}

      {values.strategy === "token_bucket" && (
        <Group grow align="flex-start">
          <NumberInput
            min={1}
            step={1}
            allowDecimal={false}
            variant="filled"
            label={t("capacity")}
            value={values.capacity}
            onChange={(value) => setField("capacity", value)}
          />
          <NumberInput
            min={1}
            step={1}
            allowDecimal={false}
            variant="filled"
            label={t("refillRate")}
            value={values.refillRate}
            onChange={(value) => setField("refillRate", value)}
          />
        </Group>
      )}

      {values.strategy === "quota_tracker" && (
        <Stack gap="md">
          <Group grow align="flex-start">
            <NumberInput
              min={1}
              step={1}
              allowDecimal={false}
              variant="filled"
              label={t("limit")}
              value={values.limit}
              onChange={(value) => setField("limit", value)}
            />
            <Select
              withAlignedLabels
              allowDeselect={false}
              variant="filled"
              label={t("period")}
              data={limitPeriodOptions}
              value={values.period}
              onChange={(value) =>
                setField("period", (value ?? values.period) as LimitPeriod)
              }
            />
          </Group>
          {isCalendarPeriod(values.period) && (
            <Group grow align="flex-start">
              <TextInput
                variant="filled"
                label={t("timezone")}
                value={values.timezone}
                onChange={(event) =>
                  setField("timezone", event.currentTarget.value)
                }
              />
              {values.period === "month" && (
                <NumberInput
                  min={1}
                  max={28}
                  step={1}
                  allowDecimal={false}
                  variant="filled"
                  label={t("anchorDay")}
                  value={values.anchorDay}
                  onChange={(value) => setField("anchorDay", value)}
                />
              )}
            </Group>
          )}
        </Stack>
      )}
    </GatewayEntityForm>
  );
};

export default LimitForm;
