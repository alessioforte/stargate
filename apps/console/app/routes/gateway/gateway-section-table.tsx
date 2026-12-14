import { Badge, Button, Tabs } from "@mantine/core";
import { LuPlus } from "react-icons/lu";
import { Panel, Table } from "@/components";
import { useTranslations } from "@/i18n";
import { columns } from "./columns";
import { gatewaySections } from "./config-utils";
import type { GatewayObjectRow } from "./gateway-table-utils";

interface Props {
  loading: boolean;
  rows: GatewayObjectRow[];
  sectionCounts: Record<string, number>;
  selectedSectionKey: string;
  onCreate: () => void;
  onOpen: () => void;
  onSectionChange: (value: string | null) => void;
  onSelect: (row: GatewayObjectRow | null) => void;
}

const GatewaySectionTable: React.FC<Props> = ({
  loading,
  rows,
  sectionCounts,
  selectedSectionKey,
  onCreate,
  onOpen,
  onSectionChange,
  onSelect,
}) => {
  const t = useTranslations();

  return (
    <>
      <Tabs value={selectedSectionKey} onChange={onSectionChange}>
        <Tabs.List>
          {gatewaySections.map((section) => (
            <Tabs.Tab
              key={section.key}
              value={section.key}
              rightSection={
                <Badge color="gray">{sectionCounts[section.key] ?? 0}</Badge>
              }
            >
              {t(section.labelKey)}
            </Tabs.Tab>
          ))}
        </Tabs.List>
      </Tabs>

      <Panel
        title={t(selectedSectionKey)}
        actions={
          <Button
            variant="default"
            leftSection={<LuPlus size={14} />}
            onClick={onCreate}
          >
            {t("newObject")}
          </Button>
        }
      >
        <Table
          columns={columns}
          data={rows}
          empty={rows.length === 0}
          loading={loading}
          meta={{
            open: onOpen,
            setSelectedItem: onSelect,
          }}
        />
      </Panel>
    </>
  );
};

export default GatewaySectionTable;
