import { view, openRow } from "./shared.mjs";

const ready = async (page) => {
  await page.getByRole("heading", { name: "Users", exact: true }).waitFor();
  await page
    .getByRole("cell", { name: "mira.vale@example.com", exact: true })
    .waitFor();
};

const openDetails = async (page, data) => {
  await openRow(page, data.userEmail);
  await page.getByRole("dialog", { name: data.userEmail }).waitFor();
};

const openCreation = async (page) => {
  await page.getByRole("button", { name: "New user" }).click();
  await page.getByRole("dialog", { name: "New user" }).waitFor();
};

export default [
  view("users", "/stargate/users", ready),
  view("users-filtered", "/stargate/users", ready, async (page, data) => {
    const filter = page.getByPlaceholder("Filter by organization");
    await filter.click();
    await filter.fill(data.organizationName);
    await page.getByRole("option", { name: data.organizationName }).click();
    await page
      .getByRole("cell", { name: "leo.rowan@example.com", exact: true })
      .waitFor({ state: "detached" });
    await page
      .getByRole("cell", { name: "mira.vale@example.com", exact: true })
      .waitFor();
  }),
  view("users-invitations", "/stargate/users", ready, async (page) => {
    await page.getByRole("tab", { name: "Invitations" }).click();
    await page
      .getByRole("cell", { name: "ada.wren@example.com", exact: true })
      .waitFor();
  }),
  view("users-create", "/stargate/users", ready, openCreation),
  view("users-create-invitation", "/stargate/users", ready, async (page) => {
    await openCreation(page);
    await page.getByText("Send registration email", { exact: true }).click();
    await page
      .getByText("App to return to (optional)", { exact: true })
      .waitFor();
  }),
  view("users-detail", "/stargate/users", ready, openDetails),
  view("users-organizations", "/stargate/users", ready, async (page, data) => {
    await openDetails(page, data);
    await page.getByRole("tab", { name: "Organizations" }).click();
    await page
      .getByRole("dialog")
      .getByText(data.organizationName, { exact: true })
      .waitFor();
  }),
  view("users-attributes", "/stargate/users", ready, async (page, data) => {
    await openDetails(page, data);
    await page.getByRole("tab", { name: "Attributes" }).click();
    await page.locator('[role="dialog"] .cm-content').waitFor();
  }),
  view(
    "users-delete-confirmation",
    "/stargate/users",
    ready,
    async (page, data) => {
      await openDetails(page, data);
      await page.getByRole("button", { name: "Delete user" }).click();
      await page.getByPlaceholder("delete").waitFor();
    },
  ),
];
