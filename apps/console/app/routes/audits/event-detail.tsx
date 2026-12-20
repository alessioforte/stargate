import { Code, SimpleGrid, Stack, Text } from "@mantine/core";
import { EntityPanel, CodeBox } from "@/components";
import type { EntityPanelTab } from "@/components";
import { useTranslations } from "@/i18n";
import type { OutboxEvent } from "@/services/types";
import { formatDate } from "@/lib/format-date";
import OutboxStatusBadge from "./status-badge";

interface Props {
  event: OutboxEvent | null;
  language: string;
  opened: boolean;
  onClose: () => void;
}

/** The payload is read-only, so the editor never reports a change. */
const ignore = () => {};

const Field = ({
  label,
  children,
}: {
  label: string;
  children: React.ReactNode;
}) => (
  <div>
    <Text size="xs" c="dimmed">
      {label}
    </Text>
    {children}
  </div>
);

const OutboxEventDetail: React.FC<Props> = ({
  event,
  language,
  opened,
  onClose,
}) => {
  const t = useTranslations();
  const date = (value?: string | null) =>
    value ? formatDate(value, null, language) : "—";
  // A newer archive can report codes without a translation: those show only as received.
  const reason = event?.archiveReason;
  const reasonKey = `archiveReasons.${reason}`;
  const reasonLabel =
    reason && t(reasonKey) !== reasonKey ? t(reasonKey) : null;

  const tabs: EntityPanelTab[] | undefined = event
    ? [
        {
          value: "details",
          label: t("details"),
          content: (
            <Stack>
              <Field label={t("eventId")}>
                <Code block>{event.eventId}</Code>
              </Field>
              {event.operationId && (
                <Field label={t("operationId")}>
                  <Code block>{event.operationId}</Code>
                </Field>
              )}
              <SimpleGrid cols={2} spacing="sm">
                <Field label={t("status")}>
                  <OutboxStatusBadge status={event.status} />
                </Field>
                <Field label={t("seq")}>
                  <Text fw={500}>{event.seq}</Text>
                </Field>
                <Field label={t("createdAt")}>
                  <Text>{date(event.createdAt)}</Text>
                </Field>
                <Field label={t("publishedAt")}>
                  <Text>{date(event.publishedAt)}</Text>
                </Field>
                {event.publishAttempts !== undefined && (
                  <Field label={t("publishAttempts")}>
                    <Text>{event.publishAttempts}</Text>
                  </Field>
                )}
                {event.nextPublishAt && (
                  <Field label={t("nextPublishAt")}>
                    <Text>{date(event.nextPublishAt)}</Text>
                  </Field>
                )}
                {event.archiveOutcome && (
                  <Field label={t("archiveOutcome")}>
                    <Text>{t(`archiveOutcomes.${event.archiveOutcome}`)}</Text>
                  </Field>
                )}
                {event.acknowledgedAt && (
                  <Field label={t("acknowledgedAt")}>
                    <Text>{date(event.acknowledgedAt)}</Text>
                  </Field>
                )}
              </SimpleGrid>
              {event.archiveReason && (
                <Field label={t("archiveReason")}>
                  {reasonLabel && <Text>{reasonLabel}</Text>}
                  <Code>{event.archiveReason}</Code>
                </Field>
              )}
            </Stack>
          ),
        },
        {
          value: "payload",
          label: t("payload"),
          flush: true,
          content: (
            <CodeBox
              readOnly
              value={JSON.stringify(event.payload, null, 2)}
              onChange={ignore}
            />
          ),
        },
      ]
    : undefined;

  return (
    <EntityPanel
      opened={opened}
      onClose={onClose}
      title={t("outboxEventDetail")}
      size="xl"
      tabs={tabs}
    />
  );
};

export default OutboxEventDetail;
