import type { OutboxEventStatus } from "@/services/types";

export const outboxStatuses: OutboxEventStatus[] = [
  "pending",
  "published",
  "archived",
  "dead_lettered",
];
