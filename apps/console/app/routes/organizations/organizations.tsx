import { useCursorPagination } from "@/hooks/use-cursor-pagination";
import { useState, useEffect } from "react";
import { useDisclosure } from "@mantine/hooks";
import useStore from "@/store";
import { Page, Panel, Table, SearchInput } from "@/components";
import type { Organization } from "@/services/types";
import { useTranslations } from "@/i18n";
import CreateOrganization from "./create-organization";
import EditOrganization from "./edit-organization";
import { columns } from "./columns";

const OrganizationsPage = () => {
  const {
    organizations,
    getOrganizations,
    createOrganization,
    updateOrganization,
  } = useStore();
  const t = useTranslations();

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

  return (
    <Page
      title={t("organizations")}
      description={t("pages.organizations")}
      actions={<CreateOrganization onSave={createOrganization} />}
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
          data={organizations?.data?.data ?? []}
          empty={organizations?.data?.data?.length === 0}
          loading={organizations?.isLoading() ?? false}
          meta={{
            open,
            setSelectedItem: setSelectedOrganization,
          }}
        />
      </Panel>
      <EditOrganization
        opened={opened}
        organization={selectedOrganization}
        onClose={() => {
          setSelectedOrganization(null);
          close();
        }}
        onSave={updateOrganization}
      />
    </Page>
  );
};

export default OrganizationsPage;
