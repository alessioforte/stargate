import { Text, TextInput } from "@mantine/core";
import { useTranslations } from "@/i18n";
import { FieldRow, FieldRows } from "./field-rows";

export interface HeaderValueRow {
  id: string;
  name: string;
  value: string;
}

interface Props {
  rows: HeaderValueRow[];
  titleKey: string;
  onAdd: () => void;
  onRemove: (id: string) => void;
  onUpdate: (id: string, patch: Partial<HeaderValueRow>) => void;
}

const HeaderValueRows: React.FC<Props> = ({
  rows,
  titleKey,
  onAdd,
  onRemove,
  onUpdate,
}) => {
  const t = useTranslations();

  return (
    <FieldRows addLabel={t("addHeader")} title={t(titleKey)} onAdd={onAdd}>
      {rows.length === 0 && <Text c="dimmed">{t("noHeaders")}</Text>}
      {rows.map((header) => (
        <FieldRow key={header.id} onRemove={() => onRemove(header.id)}>
          <TextInput
            variant="filled"
            label={t("headerName")}
            value={header.name}
            onChange={(event) =>
              onUpdate(header.id, { name: event.currentTarget.value })
            }
            style={{ flex: 1 }}
          />
          <TextInput
            variant="filled"
            label={t("headerValue")}
            value={header.value}
            onChange={(event) =>
              onUpdate(header.id, { value: event.currentTarget.value })
            }
            style={{ flex: 1 }}
          />
        </FieldRow>
      ))}
    </FieldRows>
  );
};

export default HeaderValueRows;
