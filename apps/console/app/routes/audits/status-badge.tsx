import { Badge } from "@mantine/core";
import { LuOctagonX } from "react-icons/lu";
import { useTranslations } from "@/i18n";
import type { OutboxEventStatus } from "@/services/types";

const colors: Record<OutboxEventStatus, string> = {
  pending: "yellow",
  published: "blue",
  archived: "teal",
  dead_lettered: "red",
};

/**
 * A rejection is the only state that needs an operator: its badge is filled
 * and carries an icon, so it stands out without relying on color alone.
 */
const OutboxStatusBadge = ({ status }: { status: OutboxEventStatus }) => {
  const t = useTranslations();
  const rejected = status === "dead_lettered";

  return (
    <Badge
      color={colors[status]}
      variant={rejected ? "filled" : "light"}
      leftSection={rejected ? <LuOctagonX aria-hidden /> : undefined}
    >
      {t(`outboxStatuses.${status}`)}
    </Badge>
  );
};

export default OutboxStatusBadge;
