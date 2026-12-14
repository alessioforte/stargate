import { type ColumnDef } from "@tanstack/react-table";
import { Tooltip } from "@mantine/core";
import { BsFillShieldFill } from "react-icons/bs";
import { type User } from "@/services/types";
import { getTranslation } from "@/i18n";
import { createDetailsColumn } from "@/components";
import { formatDate } from "@/lib/format-date";

interface UsersTableMeta {
  language: string;
  superAdminUsers: User[];
}

export const columns: ColumnDef<User>[] = [
  {
    accessorKey: "isSuperAdmin",
    size: 30,
    header: () => <></>,
    cell: ({ row, table }) => {
      const { superAdminUsers } = table.options.meta as UsersTableMeta;
      const isSuperAdmin = superAdminUsers.some(
        (user) => user.id === row.original.id,
      );
      return isSuperAdmin ? (
        <Tooltip
          label={getTranslation("adminPermissions.superAdmin")}
          position="right"
        >
          <BsFillShieldFill color="var(--mantine-primary-color-6)" />
        </Tooltip>
      ) : null;
    },
  },
  {
    accessorKey: "id",
    header: () => getTranslation("id"),
  },
  {
    accessorKey: "email",
    header: () => getTranslation("email"),
  },
  {
    accessorKey: "nickname",
    header: () => getTranslation("nickname"),
  },
  {
    accessorKey: "givenName",
    header: () => getTranslation("givenName"),
  },
  {
    accessorKey: "familyName",
    header: () => getTranslation("familyName"),
  },
  {
    accessorKey: "createdAt",
    header: () => getTranslation("createdAt"),
    cell: ({ row, table }) =>
      formatDate(
        row.original.createdAt,
        null,
        (table.options.meta as UsersTableMeta).language,
      ),
  },
  {
    accessorKey: "updatedAt",
    header: () => getTranslation("updatedAt"),
    cell: ({ row, table }) =>
      formatDate(
        row.original.updatedAt,
        null,
        (table.options.meta as UsersTableMeta).language,
      ),
  },
  createDetailsColumn<User>(),
];
