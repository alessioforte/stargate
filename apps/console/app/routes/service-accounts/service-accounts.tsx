import { useCursorPagination } from "@/hooks/use-cursor-pagination";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@mantine/core";
import { LuPlus } from "react-icons/lu";
import { useDisclosure } from "@mantine/hooks";
import { Page, Panel, Table, SearchInput } from "@/components";
import { useTranslations } from "@/i18n";
import type { ServiceAccount } from "@/services/types";
import useStore from "@/store";
import { createColumns } from "./columns";
import ServiceAccountPanel from "./service-account-panel";

const ServiceAccountsPage = () => {
  const {
    organizations,
    getOrganizations,
    serviceAccounts,
    getServiceAccounts,
    createServiceAccount,
    updateServiceAccount,
    deleteServiceAccount,
  } = useStore();
  const t = useTranslations();
  const language = useStore((state) => state.language);
  const tableColumns = useMemo(() => createColumns(language), [language]);

  const [opened, { open, close }] = useDisclosure(false);
  const [selectedServiceAccount, setSelectedServiceAccount] =
    useState<ServiceAccount | null>(null);
  const [search, setSearch] = useState("");
  const { cursor, pageSize, options, reset, change } = useCursorPagination(
    serviceAccounts.isSuccess() ? serviceAccounts.data?.nextCursor : null,
  );

  useEffect(() => {
    getServiceAccounts({
      q: search || undefined,
      limit: pageSize,
      cursor,
    });
  }, [getServiceAccounts, search, cursor, pageSize]);

  useEffect(() => {
    getOrganizations({ limit: 100 });
  }, [getOrganizations]);

  const handleSearch = (query: string) => {
    setSearch(query);
    reset();
  };

  return (
    <Page
      title={t("serviceAccounts")}
      description={t("pages.serviceAccounts")}
      actions={
        <Button
          leftSection={<LuPlus size={16} />}
          onClick={() => {
            setSelectedServiceAccount(null);
            open();
          }}
        >
          {t("newServiceAccount")}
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
          data={serviceAccounts?.data?.data ?? []}
          empty={serviceAccounts?.data?.data?.length === 0}
          loading={serviceAccounts?.isLoading() ?? false}
          meta={{
            open,
            setSelectedItem: setSelectedServiceAccount,
          }}
        />
      </Panel>
      {/* Closing keeps the selection, so the closing animation shows it. */}
      <ServiceAccountPanel
        opened={opened}
        organizations={organizations?.data?.data ?? []}
        serviceAccount={selectedServiceAccount}
        onClose={close}
        onCreate={async (values) => {
          const created = await createServiceAccount(values);
          if (created) setSelectedServiceAccount(created);
          return created;
        }}
        onUpdate={async (id, values) => {
          const updated = await updateServiceAccount(id, values);
          if (updated) setSelectedServiceAccount(updated);
          return updated;
        }}
        onDelete={deleteServiceAccount}
      />
    </Page>
  );
};

export default ServiceAccountsPage;
