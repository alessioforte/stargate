import { Alert, Button, Group, Modal, Stack, Text } from "@mantine/core";
import { useTranslations } from "@/i18n";
import { formatDate } from "@/lib/format-date";

type Props = {
  opened: boolean;
  loading: boolean;
  language: string;
  actorEmail?: string;
  error?: string;
  latest?: {
    version: number;
    updatedAt: string;
    updatedBy?: string | null;
  } | null;
  onReload: () => void;
  onOverwrite: () => void;
  onRetry: () => void;
};

export default function RevisionConflictDialog({
  opened,
  loading,
  language,
  actorEmail,
  error,
  latest,
  onReload,
  onOverwrite,
  onRetry,
}: Props) {
  const t = useTranslations();
  return (
    <Modal
      centered
      size="sm"
      opened={opened}
      onClose={() => {}}
      title={t("revisionConflictTitle")}
      withCloseButton={false}
      closeOnClickOutside={false}
      closeOnEscape={false}
    >
      <Stack gap="md">
        <Text size="sm">{t("revisionConflictDescription")}</Text>
        {latest && (
          <Stack gap={4}>
            <Text size="sm">
              {t("documentVersion")}: {latest.version}
            </Text>
            <Text size="sm">
              {t("updatedBy")}:{" "}
              {actorEmail ?? latest.updatedBy ?? t("systemActor")}
            </Text>
            <Text size="sm">
              {t("updatedAt")}: {formatDate(latest.updatedAt, null, language)}
            </Text>
          </Stack>
        )}
        {error && <Alert color="red">{error}</Alert>}
        <Group justify="flex-end" gap="sm">
          {error && (
            <Button onClick={onRetry} loading={loading}>
              {t("retry")}
            </Button>
          )}
          <Button
            variant="default"
            onClick={onReload}
            disabled={!latest || loading}
          >
            {t("reload")}
          </Button>
          <Button
            color="orange"
            onClick={onOverwrite}
            loading={loading}
            disabled={!latest}
          >
            {t("overwrite")}
          </Button>
        </Group>
      </Stack>
    </Modal>
  );
}
