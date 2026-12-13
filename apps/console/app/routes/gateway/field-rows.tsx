import type { ReactNode } from "react";
import { ActionIcon, Group, Stack, Text, Tooltip } from "@mantine/core";
import { IoCloseSharp } from "react-icons/io5";
import { LuPlus } from "react-icons/lu";
import { useTranslations } from "@/i18n";

interface FieldRowsProps {
  addLabel: string;
  children: ReactNode;
  title: string;
  onAdd: () => void;
}

/** A titled list of rows the user can grow. */
export const FieldRows: React.FC<FieldRowsProps> = ({
  addLabel,
  children,
  title,
  onAdd,
}) => (
  <Stack gap="xs">
    <Group justify="space-between">
      <Text fw={600}>{title}</Text>
      <Tooltip label={addLabel} position="left">
        <ActionIcon aria-label={addLabel} onClick={onAdd}>
          <LuPlus size={16} />
        </ActionIcon>
      </Tooltip>
    </Group>
    {children}
  </Stack>
);

interface FieldRowProps {
  children: ReactNode;
  removeDisabled?: boolean;
  onRemove: () => void;
}

/** Fields sharing a line, with the button that removes them level with the inputs. */
export const FieldRow: React.FC<FieldRowProps> = ({
  children,
  removeDisabled,
  onRemove,
}) => {
  const t = useTranslations();

  return (
    <Group align="flex-end" wrap="nowrap">
      {children}
      <Tooltip label={t("delete")} position="left">
        <ActionIcon
          aria-label={t("delete")}
          color="red"
          disabled={removeDisabled}
          onClick={onRemove}
        >
          <IoCloseSharp />
        </ActionIcon>
      </Tooltip>
    </Group>
  );
};
