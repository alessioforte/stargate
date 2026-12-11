import { useCursorPagination } from "@/hooks/use-cursor-pagination";
import { useState, useEffect } from "react";
import { Alert } from "@mantine/core";
import { useDisclosure } from "@mantine/hooks";
import useStore from "@/store";
import { Page, Panel, Table, SearchInput, useConfirmModal } from "@/components";
import type { User, UserInvitation } from "@/services/types";
import { useTranslations } from "@/i18n";
import CreateUser from "./create-user";
import EditUser from "./edit-user";
import { columns } from "./columns";
import { invitationColumns } from "./invitation-columns";

const UsersPage = () => {
  const {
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

  const [opened, { open, close }] = useDisclosure(false);
  const [selectedUser, setSelectedUser] = useState<User | null>(null);
  const [search, setSearch] = useState("");
  const { cursor, pageSize, options, reset, change } = useCursorPagination(
    users.isSuccess() ? users.data?.nextCursor : null,
  );
  const {
    cursor: invitationCursor,
    pageSize: invitationPageSize,
    options: invitationOptions,
    change: changeInvitations,
  } = useCursorPagination(
    userInvitations.isSuccess() ? userInvitations.data?.nextCursor : null,
  );

  useEffect(() => {
    getUsers({
      q: search || undefined,
      limit: pageSize,
      cursor,
    });
  }, [getUsers, search, cursor, pageSize]);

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
  // load and paginate independently; the page shows them in two sections.
  useEffect(() => {
    if (!invitationsEnabled || !invitationsKnown) return;
    void getUserInvitations({
      limit: invitationPageSize,
      cursor: invitationCursor,
    });
  }, [
    getUserInvitations,
    invitationCursor,
    invitationPageSize,
    invitationsEnabled,
    invitationsKnown,
  ]);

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
        <CreateUser
          organizations={organizations?.data?.data ?? []}
          apps={apps}
          onSave={createUser}
          onInvite={inviteUser}
          invitationsEnabled={invitationsEnabled}
        />
      }
    >
      {invitationsEnabled && userInvitations.isError() && (
        <Alert color="red">{userInvitations.message}</Alert>
      )}
      {invitationsEnabled && (
        <Panel title={t("invitations")}>
          <Table
            pagination
            paginationOptions={invitationOptions}
            onPaginationChange={changeInvitations}
            columns={invitationColumns}
            data={userInvitations.data?.data ?? []}
            empty={userInvitations.data?.data?.length === 0}
            loading={!invitationsKnown || userInvitations.isLoading()}
            meta={{
              onResendInvitation: (invitation: UserInvitation) => {
                void resendUserInvitation(invitation.id);
              },
              onRevokeInvitation: (invitation: UserInvitation) => {
                void confirmInvitationRevocation(invitation);
              },
            }}
          />
        </Panel>
      )}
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
          data={users?.data?.data ?? []}
          empty={users?.data?.data?.length === 0}
          loading={users?.isLoading() ?? false}
          meta={{
            open,
            superAdminUsers: superAdminUsers?.data ?? [],
            setSelectedItem: setSelectedUser,
          }}
        />
      </Panel>
      <EditUser
        opened={opened}
        user={selectedUser}
        onClose={() => {
          setSelectedUser(null);
          close();
        }}
        onSave={updateUser}
        onDelete={deleteUser}
        onAttrsSave={updateUserAttrs}
      />
      {confirmModal}
    </Page>
  );
};

export default UsersPage;
