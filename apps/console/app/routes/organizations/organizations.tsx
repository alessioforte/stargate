import { useCursorPagination } from "@/hooks/use-cursor-pagination";
import { useState, useEffect, useMemo } from "react";
import { Button } from "@mantine/core";
import { useDisclosure } from "@mantine/hooks";
import { LuPlus } from "react-icons/lu";
import useStore from "@/store";
import { Page, Panel, Table, SearchInput } from "@/components";
import type {
  CreateOrganizationRequest,
  Organization,
  UpdateOrganizationRequest,
} from "@/services/types";
import { useTranslations } from "@/i18n";
import OrganizationPanel from "./organization-panel";
import { createColumns } from "./columns";

const OrganizationsPage = () => {
  const {
    language,
    organizations,
    getOrganizations,
    createOrganization,
    updateOrganization,
    deleteOrganization,
  } = useStore();
  const t = useTranslations();
  const tableColumns = useMemo(() => createColumns(language), [language]);

  const [opened, { open, close }] = useDisclosure(false);
  const [selectedOrganization, setSelectedOrganization] =
    useState<Organization | null>(null);
  const [search, setSearch] = useState("");
  const { cursor, pageSize, options, reset, change } = useCursorPagination(
    organizations.isSuccess() ? organizations.data?.nextCursor : null,
  );

  useEffect(() => {
    getOrganizations({
      q: search || undefined,
      limit: pageSize,
      cursor,
    });
  }, [getOrganizations, search, cursor, pageSize]);

  const handleSearch = (query: string) => {
    setSearch(query);
    reset();
  };

  const handleNew = () => {
    setSelectedOrganization(null);
    open();
  };

  const handleCreate = async (organization: CreateOrganizationRequest) => {
    const created = await createOrganization(organization);
    if (created) setSelectedOrganization(created);
    return created;
  };

  const handleUpdate = async (
    id: string,
    organization: UpdateOrganizationRequest,
  ) => {
    const updated = await updateOrganization(id, organization);
    if (updated) setSelectedOrganization(updated);
    return updated;
  };

  return (
    <Page
      title={t("organizations")}
      description={t("pages.organizations")}
      actions={
        <Button leftSection={<LuPlus size={16} />} onClick={handleNew}>
          {t("newOrganization")}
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
          data={organizations?.data?.data ?? []}
          empty={organizations?.data?.data?.length === 0}
          loading={organizations?.isLoading() ?? false}
          meta={{
            open,
            setSelectedItem: setSelectedOrganization,
          }}
        />
      </Panel>
      {/* Closing keeps the selection, so the closing animation shows it. */}
      <OrganizationPanel
        opened={opened}
        organization={selectedOrganization}
        onClose={close}
        onCreate={handleCreate}
        onUpdate={handleUpdate}
        onDelete={deleteOrganization}
      />
    </Page>
  );
};

export default OrganizationsPage;
