import { type ColumnDef } from "@tanstack/react-table";
import { type Organization } from "@/services/types";
import { getTranslation } from "@/i18n";
import { createDetailsColumn } from "@/components";
import { formatDate } from "@/lib/format-date";

export const createColumns = (language: string): ColumnDef<Organization>[] => [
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
  createDetailsColumn<Organization>(),
];
