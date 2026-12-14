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
  },
  {
    accessorKey: "name",
    header: () => getTranslation("name").toLowerCase(),
  },
  {
    accessorKey: "description",
    header: () => getTranslation("description").toLowerCase(),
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
  createDetailsColumn<ServiceAccount>(),
];
