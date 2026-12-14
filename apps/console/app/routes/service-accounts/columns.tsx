import { type ColumnDef } from "@tanstack/react-table";
import { getTranslation } from "@/i18n";
import { type ServiceAccount } from "@/services/types";
import { createDetailsColumn } from "@/components";
import { formatDate } from "@/lib/format-date";

export const createColumns = (
  language: string,
): ColumnDef<ServiceAccount>[] => [
  {
    accessorKey: "id",
    header: () => getTranslation("id"),
  },
  {
    accessorKey: "name",
    header: () => getTranslation("name"),
  },
  {
    accessorKey: "description",
    header: () => getTranslation("description"),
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
  createDetailsColumn<ServiceAccount>(),
];
