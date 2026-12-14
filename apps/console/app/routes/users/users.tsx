import { useCursorPagination } from "@/hooks/use-cursor-pagination";
import { useState, useEffect } from "react";
import { Alert, Box, Button, Stack, Tabs } from "@mantine/core";
import { useDisclosure } from "@mantine/hooks";
import { LuPlus } from "react-icons/lu";
import useStore from "@/store";
import {
  AsyncSearchSelect,
  type AsyncSearchSelectOption,
  Page,
  Panel,
  Table,
  SearchInput,
  useConfirmModal,
} from "@/components";
import type {
  CreateUserInvitationRequest,
  CreateUserRequest,
  JsonValue,
  UpdateUserRequest,
  User,
  UserInvitation,
} from "@/services/types";
import { useTranslations } from "@/i18n";
import UserPanel from "./user-panel";
import { columns } from "./columns";
import { invitationColumns } from "./invitation-columns";

type PageTab = "users" | "invitations";

const UsersPage = () => {
  const {
    language,
    adminHealth,
    getAdminHealth,
    users,
    userInvitations,
    organizations,
    oauthClients,
    superAdminUsers,
    getUsers,
    getUserInvitations,
    getOrganizations,
    searchOrganizationOptions,
    getOAuthClients,
    getSuperAdminUsers,
    createUser,
    inviteUser,
    resendUserInvitation,
    revokeUserInvitation,
    updateUser,
    deleteUser,
    updateUserAttrs,
  } = useStore();
  const t = useTranslations();
  const { confirm, confirmModal } = useConfirmModal();

  const [tab, setTab] = useState<PageTab>("users");
  const [opened, { open, close }] = useDisclosure(false);
  const [selectedUser, setSelectedUser] = useState<User | null>(null);
  const [search, setSearch] = useState("");
  const [organization, setOrganization] =
    useState<AsyncSearchSelectOption | null>(null);
  const [invitationSearch, setInvitationSearch] = useState("");
  // Remounting the invitation search box empties it.
  const [invitationSearchKey, setInvitationSearchKey] = useState(0);
  const { cursor, pageSize, options, reset, change } = useCursorPagination(
    users.isSuccess() ? users.data?.nextCursor : null,
  );
  const {
    cursor: invitationCursor,
    pageSize: invitationPageSize,
    options: invitationOptions,
    reset: resetInvitations,
    change: changeInvitations,
  } = useCursorPagination(
    userInvitations.isSuccess() ? userInvitations.data?.nextCursor : null,
  );

  useEffect(() => {
    getUsers({
      q: search || undefined,
      organizationId: organization?.value,
      limit: pageSize,
      cursor,
    });
  }, [getUsers, search, organization, cursor, pageSize]);

  useEffect(() => {
    getSuperAdminUsers();
  }, [getSuperAdminUsers]);

  // The signup mode decides whether invitations are offered. Until it is
  // known (or without permission to read it) they are, and the server has
  // the last word.
  const healthIdle = adminHealth.isIdle();
  useEffect(() => {
    if (healthIdle) void getAdminHealth();
  }, [healthIdle, getAdminHealth]);
  const invitationsEnabled = adminHealth.data?.features.signupMode !== "closed";
  // A poll sets the item back to loading without clearing the data it already
  // received, so one response keeps this flag stable afterwards.
  const invitationsKnown = adminHealth.data != null || adminHealth.isError();

  // Users and invitations are separate cursor-paginated collections, so they
  // load, search and paginate independently; each has its own tab.
  useEffect(() => {
    if (!invitationsEnabled || !invitationsKnown) return;
    void getUserInvitations({
      q: invitationSearch || undefined,
      limit: invitationPageSize,
      cursor: invitationCursor,
    });
  }, [
    getUserInvitations,
    invitationSearch,
    invitationCursor,
    invitationPageSize,
    invitationsEnabled,
    invitationsKnown,
  ]);

  // Choices for the initial organization of a new user.
  useEffect(() => {
    getOrganizations({ limit: 100 });
  }, [getOrganizations]);

  // The invitation form can send the user back to an app that starts the
  // login (OpenID Connect Core 1.0 §4). Without permission to list clients
  // the select stays empty and the invitation goes without an app.
  useEffect(() => {
    getOAuthClients({ limit: 100 });
  }, [getOAuthClients]);

  const apps = (oauthClients?.data?.data ?? [])
    .filter((client) => client.enabled && client.initiateLoginUri)
    .map((client) => ({ id: client.clientId, name: client.name }));

  const handleSearch = (query: string) => {
    setSearch(query);
    reset();
  };

  const handleOrganization = (option: AsyncSearchSelectOption | null) => {
    setOrganization(option);
    reset();
  };

  const handleInvitationSearch = (query: string) => {
    setInvitationSearch(query);
    resetInvitations();
  };

  const handleNew = () => {
    setSelectedUser(null);
    open();
  };

  const handleCreate = async (user: CreateUserRequest) => {
    const created = await createUser(user);
    if (created) setSelectedUser(created);
    return created;
  };

  const handleUpdate = async (id: string, user: UpdateUserRequest) => {
    const updated = await updateUser(id, user);
    if (updated) setSelectedUser(updated);
    return updated;
  };

  const handleUpdateAttrs = async (id: string, attrs: JsonValue) => {
    const updated = await updateUserAttrs(id, attrs);
    if (updated) setSelectedUser(updated);
    return updated;
  };

  // A new invitation is the newest one: show the unfiltered first page.
  const handleInvite = async (invitation: CreateUserInvitationRequest) => {
    const sent = await inviteUser(invitation);
    if (sent) {
      close();
      setTab("invitations");
      setInvitationSearch("");
      setInvitationSearchKey((key) => key + 1);
      resetInvitations();
    }
    return sent;
  };

  const confirmInvitationRevocation = async (invitation: UserInvitation) => {
    const confirmed = await confirm({
      title: t("revokeInvitation"),
      confirmLabel: t("revoke"),
      message: t("confirmRevokeInvitation", { email: invitation.email }),
    });
    if (confirmed) await revokeUserInvitation(invitation.id);
  };

  return (
    <Page
      title={t("users")}
      description={t("pages.users")}
      actions={
        <Button leftSection={<LuPlus size={16} />} onClick={handleNew}>
          {t("newUser")}
        </Button>
      }
    >
      <Tabs
        value={invitationsEnabled ? tab : "users"}
        onChange={(value) => value && setTab(value as PageTab)}
      >
        {invitationsEnabled && (
          <Tabs.List mb="md">
            <Tabs.Tab value="users">{t("users")}</Tabs.Tab>
            <Tabs.Tab value="invitations">{t("invitations")}</Tabs.Tab>
          </Tabs.List>
        )}

        <Tabs.Panel value="users">
          <Panel
            toolbar={
              <>
                <SearchInput
                  placeholder={t("search")}
                  onSearch={handleSearch}
                />
                {/* As wide as the search box beside it. */}
                <Box w={280} maw="100%">
                  <AsyncSearchSelect
                    aria-label={t("filterByOrganization")}
                    placeholder={t("filterByOrganization")}
                    fetchFn={searchOrganizationOptions}
                    value={organization}
                    onChange={handleOrganization}
                  />
                </Box>
              </>
            }
          >
            <Table
              pagination
              paginationOptions={options}
              onPaginationChange={change}
              columns={columns}
              data={users?.data?.data ?? []}
              empty={users?.data?.data?.length === 0}
              loading={users?.isLoading() ?? false}
              meta={{
                open,
                language,
                superAdminUsers: superAdminUsers?.data ?? [],
                setSelectedItem: setSelectedUser,
              }}
            />
          </Panel>
        </Tabs.Panel>

        {invitationsEnabled && (
          <Tabs.Panel value="invitations">
            <Stack gap="md">
              {userInvitations.isError() && (
                <Alert color="red">{userInvitations.message}</Alert>
              )}
              <Panel
                toolbar={
                  <SearchInput
                    key={invitationSearchKey}
                    placeholder={t("search")}
                    onSearch={handleInvitationSearch}
                  />
                }
              >
                {/* Narrower than its columns, the badge and actions get cut:
                    scroll instead. */}
                <Table
                  minWidth={690}
                  pagination
                  paginationOptions={invitationOptions}
                  onPaginationChange={changeInvitations}
                  columns={invitationColumns}
                  data={userInvitations.data?.data ?? []}
                  empty={userInvitations.data?.data?.length === 0}
                  loading={!invitationsKnown || userInvitations.isLoading()}
                  meta={{
                    language,
                    onResendInvitation: (invitation: UserInvitation) => {
                      void resendUserInvitation(invitation.id);
                    },
                    onRevokeInvitation: (invitation: UserInvitation) => {
                      void confirmInvitationRevocation(invitation);
                    },
                  }}
                />
              </Panel>
            </Stack>
          </Tabs.Panel>
        )}
      </Tabs>
      {/* Closing keeps the selection, so the closing animation shows it. */}
      <UserPanel
        apps={apps}
        invitationsEnabled={invitationsEnabled}
        opened={opened}
        organizations={organizations?.data?.data ?? []}
        user={selectedUser}
        onClose={close}
        onCreate={handleCreate}
        onDelete={deleteUser}
        onInvite={handleInvite}
        onUpdate={handleUpdate}
        onUpdateAttrs={handleUpdateAttrs}
      />
      {confirmModal}
    </Page>
  );
};

export default UsersPage;
