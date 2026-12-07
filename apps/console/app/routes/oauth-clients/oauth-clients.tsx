import { useCursorPagination } from "@/hooks/use-cursor-pagination";
import { useEffect, useState } from "react";
import { useDisclosure } from "@mantine/hooks";
import { Page, Panel, Table, SearchInput } from "@/components";
import { useTranslations } from "@/i18n";
import type { OAuthClient } from "@/services/types";
import useStore from "@/store";
import { columns } from "./columns";
import CreateOAuthClient from "./create-oauth-client";
import EditOAuthClient from "./edit-oauth-client";

const OAuthClientsPage = () => {
  const {
    oauthClients,
    getOAuthClients,
    createOAuthClient,
    updateOAuthClient,
    enableOAuthClient,
    disableOAuthClient,
    deleteOAuthClient,
    rotateOAuthClientSecret,
  } = useStore();
  const t = useTranslations();

  const [opened, { open, close }] = useDisclosure(false);
  const [selectedOAuthClient, setSelectedOAuthClient] =
    useState<OAuthClient | null>(null);
  const [search, setSearch] = useState("");
  const { cursor, pageSize, options, reset, change } = useCursorPagination(
    oauthClients.isSuccess() ? oauthClients.data?.nextCursor : null,
  );

  useEffect(() => {
    getOAuthClients({
      q: search || undefined,
      limit: pageSize,
      cursor,
    });
  }, [getOAuthClients, search, cursor, pageSize]);

  const handleSearch = (query: string) => {
    setSearch(query);
    reset();
  };

  return (
    <Page
      title={t("oauthClients")}
      description={t("pages.oauthClients")}
      actions={<CreateOAuthClient onSave={createOAuthClient} />}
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
          data={oauthClients?.data?.data ?? []}
          empty={oauthClients?.data?.data?.length === 0}
          loading={oauthClients?.isLoading() ?? false}
          meta={{
            open,
            setSelectedItem: setSelectedOAuthClient,
          }}
        />
      </Panel>
      <EditOAuthClient
        opened={opened}
        oauthClient={selectedOAuthClient}
        onClose={() => {
          setSelectedOAuthClient(null);
          close();
        }}
        onSave={updateOAuthClient}
        onEnable={enableOAuthClient}
        onDisable={disableOAuthClient}
        onDelete={deleteOAuthClient}
        onRotateSecret={rotateOAuthClientSecret}
      />
    </Page>
  );
};

export default OAuthClientsPage;
