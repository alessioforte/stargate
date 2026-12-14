import { useCursorPagination } from "@/hooks/use-cursor-pagination";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@mantine/core";
import { LuPlus } from "react-icons/lu";
import { useDisclosure } from "@mantine/hooks";
import { Page, Panel, Table, SearchInput } from "@/components";
import { useTranslations } from "@/i18n";
import type { ApiKey } from "@/services/types";
import useStore from "@/store";
import { createColumns } from "./columns";
import ApiKeyPanel from "./api-key-panel";

const APIKeysPage = () => {
  const {
    apiKeys,
    getApiKeys,
    createApiKey,
    updateApiKeyAttrs,
    revokeApiKey,
    deleteApiKey,
  } = useStore();
  const t = useTranslations();
  const language = useStore((state) => state.language);
  const tableColumns = useMemo(() => createColumns(language), [language]);

  const [opened, { open, close }] = useDisclosure(false);
  const [selectedApiKey, setSelectedApiKey] = useState<ApiKey | null>(null);
  const [search, setSearch] = useState("");
  const { cursor, pageSize, options, reset, change } = useCursorPagination(
    apiKeys.isSuccess() ? apiKeys.data?.nextCursor : null,
  );

  useEffect(() => {
    getApiKeys({
      q: search || undefined,
      limit: pageSize,
      cursor,
    });
  }, [getApiKeys, search, cursor, pageSize]);

  const handleSearch = (query: string) => {
    setSearch(query);
    reset();
  };

  return (
    <Page
      title={t("apiKeys")}
      description={t("pages.apiKeys")}
      actions={
        <Button
          leftSection={<LuPlus size={16} />}
          onClick={() => {
            setSelectedApiKey(null);
            open();
          }}
        >
          {t("newApiKey")}
        </Button>
      }
    >
      <Panel
        toolbar={
          <SearchInput placeholder={t("search")} onSearch={handleSearch} />
        }
      >
        <Table
          pagination
          paginationOptions={options}
          onPaginationChange={change}
          columns={tableColumns}
          data={apiKeys?.data?.data ?? []}
          empty={apiKeys?.data?.data?.length === 0}
          loading={apiKeys?.isLoading() ?? false}
          meta={{
            open,
            setSelectedItem: setSelectedApiKey,
          }}
        />
      </Panel>
      {/* Closing keeps the selection, so the closing animation shows it. */}
      <ApiKeyPanel
        opened={opened}
        apiKey={selectedApiKey}
        onClose={close}
        onCreate={async (values) => {
          const created = await createApiKey(values);
          if (created) setSelectedApiKey(created);
          return created;
        }}
        onUpdate={async (id, attrs) => {
          const updated = await updateApiKeyAttrs(id, attrs);
          if (updated) setSelectedApiKey(updated);
          return updated;
        }}
        onRevoke={revokeApiKey}
        onDelete={deleteApiKey}
      />
    </Page>
  );
};

export default APIKeysPage;
