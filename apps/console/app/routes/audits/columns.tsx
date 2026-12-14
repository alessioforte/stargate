import { Badge, Code, Group } from "@mantine/core";
import { type ColumnDef } from "@tanstack/react-table";
import { type OutboxEvent } from "@/services/types";
import { getTranslation } from "@/i18n";
import { createDetailsColumn } from "@/components";
import { formatDate } from "@/lib/format-date";

export const createColumns = (language: string): ColumnDef<OutboxEvent>[] => [
  {
    accessorKey: "seq",
    header: () => getTranslation("seq"),
    size: 50,
  },
  {
    accessorKey: "eventId",
    header: () => getTranslation("eventId"),
    cell: ({ row }) => <Code>{row.original.eventId}</Code>,
  },
  {
    accessorKey: "operationId",
    header: () => getTranslation("operationId"),
    cell: ({ row }) =>
      row.original.operationId ? (
        <Code>{row.original.operationId}</Code>
      ) : (
        <span style={{ color: "var(--mantine-color-dimmed)" }}>—</span>
      ),
  },
  {
    accessorKey: "payload.action",
    header: () => getTranslation("action"),
    size: 200,
    cell: ({ row }) => {
      const payload = row.original.payload as { action?: string };
      const [resource, action] = payload?.action?.split(".") ?? [];
      return (
        <Group gap={5} wrap="nowrap">
          {resource && <Badge variant="transparent">{resource}</Badge>}
          {action && <Badge color="pink">{action}</Badge>}
        </Group>
      );
    },
  },
  {
    accessorKey: "status",
    header: () => getTranslation("status"),
    size: 90,
    cell: ({ row }) => (
      <Badge color={row.original.status === "published" ? "teal" : "yellow"}>
        {row.original.status}
      </Badge>
    ),
  },
  {
    accessorKey: "createdAt",
    header: () => getTranslation("createdAt"),
    cell: (props) => formatDate(props.row.original.createdAt, null, language),
  },
  {
    accessorKey: "publishedAt",
    header: () => getTranslation("publishedAt"),
    cell: (props) =>
      props.row.original.publishedAt ? (
        formatDate(props.row.original.publishedAt, null, language)
      ) : (
        <span style={{ color: "var(--mantine-color-dimmed)" }}>—</span>
      ),
  },
  createDetailsColumn<OutboxEvent>(),
];
