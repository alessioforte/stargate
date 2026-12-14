import { useCursorPagination } from "@/hooks/use-cursor-pagination";
import { useEffect, useState } from "react";
import { Button } from "@mantine/core";
import { useDisclosure } from "@mantine/hooks";
import { LuPlus } from "react-icons/lu";
import { Page, Panel, Table, SearchInput } from "@/components";
import { useTranslations } from "@/i18n";
import type {
  CreateOAuthClientRequest,
  OAuthClient,
  UpdateOAuthClientRequest,
} from "@/services/types";
import useStore from "@/store";
import { createColumns } from "./columns";
import OAuthClientPanel from "./oauth-client-panel";

const OAuthClientsPage = () => {
  const {
    language,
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

  const handleNew = () => {
    setSelectedOAuthClient(null);
    open();
  };

  const handleCreate = async (oauthClient: CreateOAuthClientRequest) => {
    const created = await createOAuthClient(oauthClient);
    if (created) setSelectedOAuthClient(created);
    return created;
  };

  const handleUpdate = async (
    clientId: string,
    oauthClient: UpdateOAuthClientRequest,
  ) => {
    const updated = await updateOAuthClient(clientId, oauthClient);
    if (updated) setSelectedOAuthClient(updated);
    return updated;
  };

  const handleEnable = async (clientId: string) => {
    const updated = await enableOAuthClient(clientId);
    if (updated) {
      setSelectedOAuthClient((current) =>
        current?.clientId === clientId ? updated : current,
      );
    }
    return updated;
  };

  const handleDisable = async (clientId: string) => {
    const updated = await disableOAuthClient(clientId);
    if (updated) {
      setSelectedOAuthClient((current) =>
        current?.clientId === clientId ? updated : current,
      );
    }
    return updated;
  };

  return (
    <Page
      title={t("oauthClients")}
      description={t("pages.oauthClients")}
      actions={
        <Button leftSection={<LuPlus size={16} />} onClick={handleNew}>
          {t("newOAuthClient")}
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
          columns={createColumns(language)}
          data={oauthClients?.data?.data ?? []}
          empty={oauthClients?.data?.data?.length === 0}
          loading={oauthClients?.isLoading() ?? false}
          meta={{
            open,
            setSelectedItem: setSelectedOAuthClient,
          }}
        />
      </Panel>
      {/* Closing keeps the selection, so the closing animation shows it. */}
      <OAuthClientPanel
        opened={opened}
        oauthClient={selectedOAuthClient}
        onClose={close}
        onCreate={handleCreate}
        onUpdate={handleUpdate}
        onEnable={handleEnable}
        onDisable={handleDisable}
        onDelete={deleteOAuthClient}
        onRotateSecret={rotateOAuthClientSecret}
      />
    </Page>
  );
};

export default OAuthClientsPage;
