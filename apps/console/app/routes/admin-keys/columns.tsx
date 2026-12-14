import { Badge } from "@mantine/core";
import { type ColumnDef } from "@tanstack/react-table";
import { type AdminKey } from "@/services/types";
import { getTranslation } from "@/i18n";
import { createDetailsColumn } from "@/components";
import { formatDate } from "@/lib/format-date";

export const createColumns = (language: string): ColumnDef<AdminKey>[] => [
  {
    accessorKey: "id",
  },
  {
    accessorKey: "label",
    header: () => getTranslation("label").toLowerCase(),
  },
  {
    accessorKey: "createdAt",
    header: () => getTranslation("createdAt").toLowerCase(),
    cell: (props) => formatDate(props.row.original.createdAt, null, language),
  },
  {
    accessorKey: "updatedAt",
    header: () => getTranslation("updatedAt").toLowerCase(),
    cell: (props) => formatDate(props.row.original.updatedAt, null, language),
  },
  {
    accessorKey: "revoked",
    header: () => getTranslation("status").toLowerCase(),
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
