import { useCursorPagination } from "@/hooks/use-cursor-pagination";
import { useEffect, useState } from "react";
import { useDisclosure } from "@mantine/hooks";
import { Page, Panel, Table, SearchInput } from "@/components";
import { useTranslations } from "@/i18n";
import type { ApiKey } from "@/services/types";
import useStore from "@/store";
import { columns } from "./columns";
import CreateApiKey from "./create-api-key";
import EditApiKey from "./edit-api-key";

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
      actions={<CreateApiKey onSave={createApiKey} />}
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
          columns={columns}
          data={apiKeys?.data?.data ?? []}
          empty={apiKeys?.data?.data?.length === 0}
          loading={apiKeys?.isLoading() ?? false}
          meta={{
            open,
            setSelectedItem: setSelectedApiKey,
          }}
        />
      </Panel>
      <EditApiKey
        opened={opened}
        apiKey={selectedApiKey}
        onClose={() => {
          setSelectedApiKey(null);
          close();
        }}
        onAttrsSave={updateApiKeyAttrs}
        onRevoke={revokeApiKey}
        onDelete={deleteApiKey}
      />
    </Page>
  );
};

export default APIKeysPage;
