import { Badge, Button, Group, Text } from "@mantine/core";
import type { ColumnDef } from "@tanstack/react-table";
import { getTranslation } from "@/i18n";
import { formatDate } from "@/lib/format-date";
import type { UserInvitation } from "@/services/types";

interface InvitationsTableMeta {
  language: string;
  onResendInvitation: (invitation: UserInvitation) => void;
  onRevokeInvitation: (invitation: UserInvitation) => void;
}

export const invitationColumns: ColumnDef<UserInvitation>[] = [
  {
    accessorKey: "email",
    size: 260,
    header: () => getTranslation("email").toLowerCase(),
  },
  {
    accessorKey: "status",
    size: 100,
    header: () => getTranslation("status").toLowerCase(),
    cell: ({ row }) => {
      const expired = row.original.status === "expired";
      return (
        <Badge color={expired ? "red" : "blue"} variant="light">
          {getTranslation(
            expired
              ? "invitationStatuses.expired"
              : "invitationStatuses.pending",
          )}
        </Badge>
      );
    },
  },
  {
    accessorKey: "expiresAt",
    size: 160,
    header: () => getTranslation("expiresAt").toLowerCase(),
    cell: ({ row, table }) => (
      <Text c={row.original.status === "expired" ? "red" : undefined}>
        {formatDate(
          row.original.expiresAt,
          null,
          (table.options.meta as unknown as InvitationsTableMeta).language,
        )}
      </Text>
    ),
  },
  {
    id: "actions",
    size: 170,
    header: () => <></>,
    cell: ({ row, table }) => {
      const meta = table.options.meta as unknown as InvitationsTableMeta;
      return (
        <Group gap={4} justify="flex-end" wrap="nowrap">
          <Button
            variant="subtle"
            onClick={() => meta.onResendInvitation(row.original)}
          >
            {getTranslation("resend")}
          </Button>
          <Button
            variant="subtle"
            color="red"
            onClick={() => meta.onRevokeInvitation(row.original)}
          >
            {getTranslation("revoke")}
          </Button>
        </Group>
      );
    },
  },
];
