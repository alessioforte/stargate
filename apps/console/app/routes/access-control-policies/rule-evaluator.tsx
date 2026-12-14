import {
  Alert,
  Badge,
  Box,
  Button,
  Group,
  Select,
  SimpleGrid,
  Text,
  TextInput,
} from "@mantine/core";
import { useForm } from "@mantine/form";
import { GoShieldCheck, GoShieldX } from "react-icons/go";
import { LuTestTube } from "react-icons/lu";
import { useTranslations } from "@/i18n";
import type {
  AccessControlResourceAction,
  EvaluateAccessControlRequest,
  EvaluateAccessControlResponse,
  JsonValue,
} from "@/services/types";
import { CodeBox, Panel } from "@/components";
import classes from "./access-control-policies.module.css";

interface FormValues {
  action: AccessControlResourceAction | "";
  context: string;
  resource: string;
  subject: string;
}

interface Props {
  error?: string;
  loading: boolean;
  result?: EvaluateAccessControlResponse | null;
  onEvaluate: (
    request: EvaluateAccessControlRequest,
  ) => Promise<EvaluateAccessControlResponse | null>;
}

const DEFAULT_CONTEXT = `{
  "user.role": "admin"
}`;

const actionOptions: { value: AccessControlResourceAction; label: string }[] = [
  "READ",
  "WRITE",
  "DELETE",
  "CREATE",
  "UPDATE",
  "EXECUTE",
  "ADMIN",
  "ANY",
  "*",
].map((value) => ({
  value: value as AccessControlResourceAction,
  label: value,
}));

function parseContext(value: string): Record<string, JsonValue> {
  const parsed = JSON.parse(value) as JsonValue;
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("invalidContextJson");
  }

  return parsed as Record<string, JsonValue>;
}

const Metric = ({
  label,
  value,
}: {
  label: string;
  value: React.ReactNode;
}) => (
  <Box>
    <Text size="xs" c="dimmed">
      {label}
    </Text>
    <Text fw={700}>{value}</Text>
  </Box>
);

const RuleEvaluator: React.FC<Props> = ({
  error,
  loading,
  result,
  onEvaluate,
}) => {
  const t = useTranslations();
  const form = useForm<FormValues>({
    initialValues: {
      action: "READ",
      context: DEFAULT_CONTEXT,
      resource: "reports",
      subject: "user",
    },
    validate: {
      context: (value) => {
        try {
          parseContext(value);
          return null;
        } catch {
          return t("invalidContextJson");
        }
      },
      resource: (value) =>
        value.trim().length > 0 ? null : t("resourceRequired"),
      subject: (value) =>
        value.trim().length > 0 ? null : t("subjectRequired"),
    },
  });

  const handleSubmit = (values: FormValues) => {
    return onEvaluate({
      action: values.action || null,
      context: parseContext(values.context),
      resource: values.resource.trim(),
      subject: values.subject.trim(),
    });
  };

  return (
    <form onSubmit={form.onSubmit(handleSubmit)}>
      <Panel
        title={t("ruleEvaluator")}
        toolbar={<Text c="dimmed">{t("ruleEvaluatorHint")}</Text>}
        actions={
          <Button type="submit" leftSection={<LuTestTube />} loading={loading}>
            {t("evaluate")}
          </Button>
        }
      >
        {error && (
          <Alert color="red" radius={0}>
            {error}
          </Alert>
        )}

        <SimpleGrid
          p="var(--app-panel-padding)"
          cols={{ base: 1, sm: 3 }}
          spacing="sm"
        >
          <TextInput
            withAsterisk
            label={t("subject")}
            {...form.getInputProps("subject")}
          />
          <TextInput
            withAsterisk
            label={t("resource")}
            {...form.getInputProps("resource")}
          />
          <Select
            clearable
            label={t("action")}
            data={actionOptions}
            value={form.values.action || null}
            onChange={(value) =>
              form.setFieldValue(
                "action",
                (value as AccessControlResourceAction | null) ?? "",
              )
            }
          />
        </SimpleGrid>

        <div className={classes.label}>
          {t("contextJson")}
          {form.errors.context && (
            <Text size="xs" c="red">
              {form.errors.context}
            </Text>
          )}
        </div>
        <div className={classes.editor}>
          <CodeBox
            value={form.values.context}
            onChange={(value) => form.setFieldValue("context", value)}
          />
        </div>

        {result && (
          <div className={classes.results}>
            <Group gap="xl">
              <Metric label={t("allowCount")} value={result.allowCount} />
              <Metric label={t("denyCount")} value={result.denyCount} />
              <Metric
                label={t("matchedPolicies")}
                value={result.matchedPolicies.join(", ") || "-"}
              />
              <Metric
                label={t("appliedPolicies")}
                value={result.appliedPolicies.join(", ") || "-"}
              />
            </Group>
            <Badge
              color={result.allowed ? "teal" : "red"}
              leftSection={result.allowed ? <GoShieldCheck /> : <GoShieldX />}
            >
              {result.allowed ? t("allowed") : t("denied")}
            </Badge>
          </div>
        )}
      </Panel>
    </form>
  );
};

export default RuleEvaluator;
