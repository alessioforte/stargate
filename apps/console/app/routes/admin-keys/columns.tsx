import { Badge } from "@mantine/core";
import { type ColumnDef } from "@tanstack/react-table";
import { type AdminKey } from "@/services/types";
import { getTranslation } from "@/i18n";
import { createDetailsColumn } from "@/components";
import { formatDate } from "@/lib/format-date";

export const createColumns = (language: string): ColumnDef<AdminKey>[] => [
  {
    accessorKey: "id",
    header: () => getTranslation("id"),
  },
  {
    accessorKey: "label",
    header: () => getTranslation("label"),
  },
  {
    accessorKey: "createdAt",
    header: () => getTranslation("createdAt"),
    cell: (props) => formatDate(props.row.original.createdAt, null, language),
  },
  {
    accessorKey: "updatedAt",
    header: () => getTranslation("updatedAt"),
    cell: (props) => formatDate(props.row.original.updatedAt, null, language),
  },
  {
    accessorKey: "revoked",
    header: () => getTranslation("status"),
    cell: ({ row }) => (
      <Badge color={row.original.revoked ? "red" : "teal"}>
        {row.original.revoked
          ? getTranslation("revoked")
          : getTranslation("active")}
      </Badge>
    ),
  },
  createDetailsColumn<AdminKey>(),
];
