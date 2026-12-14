import { useEffect, useMemo, useState } from "react";
import { Button } from "@mantine/core";
import { LuPlus } from "react-icons/lu";
import { useDisclosure } from "@mantine/hooks";
import useStore from "@/store";
import { Page, Panel, Table, SearchInput } from "@/components";
import type { AdminKey } from "@/services/types";
import { useTranslations } from "@/i18n";
import AdminKeyPanel from "./admin-key-panel";
import { createColumns } from "./columns";

const DEFAULT_PAGE_SIZE = 20;

const AdminKeysPage = () => {
  const {
    adminKeys,
    getAdminKeys,
    createAdminKey,
    updateAdminKey,
    revokeAdminKey,
  } = useStore();
  const t = useTranslations();
  const language = useStore((state) => state.language);
  const tableColumns = useMemo(() => createColumns(language), [language]);

  const [opened, { open, close }] = useDisclosure(false);
  const [selectedAdminKey, setSelectedAdminKey] = useState<AdminKey | null>(
    null,
  );
  const [search, setSearch] = useState("");
  const [pagination, setPagination] = useState({
    pageIndex: 0,
    pageSize: DEFAULT_PAGE_SIZE,
  });

  useEffect(() => {
    getAdminKeys({
      q: search || undefined,
      limit: pagination.pageSize,
      offset: pagination.pageIndex * pagination.pageSize,
    });
  }, [getAdminKeys, search, pagination.pageIndex, pagination.pageSize]);

  useEffect(() => {
    const total = adminKeys?.data?.total;
    if (total === undefined) return;

    const lastPageIndex = Math.max(
      0,
      Math.ceil(total / pagination.pageSize) - 1,
    );
    if (pagination.pageIndex > lastPageIndex) {
      setPagination((current) => ({
        ...current,
        pageIndex: lastPageIndex,
      }));
    }
  }, [pagination.pageIndex, pagination.pageSize, adminKeys?.data?.total]);

  const handleSearch = (query: string) => {
    setSearch(query);
    setPagination({ pageIndex: 0, pageSize: DEFAULT_PAGE_SIZE });
  };

  return (
    <Page
      title={t("adminKeys")}
      description={t("pages.adminKeys")}
      actions={
        <Button
          leftSection={<LuPlus size={16} />}
          onClick={() => {
            setSelectedAdminKey(null);
            open();
          }}
        >
          {t("newAdminKey")}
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
          paginationOptions={{
            defaultPageSize: DEFAULT_PAGE_SIZE,
            pageIndex: pagination.pageIndex,
            pageSize: pagination.pageSize,
            totalItems: adminKeys?.data?.total,
          }}
          onPaginationChange={({ pageIndex, pageSize }) => {
            setPagination({ pageIndex, pageSize });
          }}
          columns={tableColumns}
          data={adminKeys?.data?.data ?? []}
          empty={adminKeys?.data?.data?.length === 0}
          loading={adminKeys?.isLoading() ?? false}
          meta={{
            open,
            setSelectedItem: setSelectedAdminKey,
          }}
        />
      </Panel>
      {/* Closing keeps the selection, so the closing animation shows it. */}
      <AdminKeyPanel
        opened={opened}
        adminKey={selectedAdminKey}
        onClose={close}
        onCreate={async (values) => {
          const created = await createAdminKey(values);
          if (created) setSelectedAdminKey(created);
          return created;
        }}
        onUpdate={async (id, values) => {
          const updated = await updateAdminKey(id, values);
          if (updated) setSelectedAdminKey(updated);
          return updated;
        }}
        onRevoke={revokeAdminKey}
      />
    </Page>
  );
};

export default AdminKeysPage;
