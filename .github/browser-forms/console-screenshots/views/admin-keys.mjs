import { view, openRow } from "./shared.mjs";

const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Admin keys", exact: true })
    .waitFor();
  await page
    .getByRole("cell", { name: "Directory manager", exact: true })
    .waitFor();
};
const openDetails = (page) => openRow(page, "Directory manager");
const openCreate = async (page) => {
  await page.getByRole("button", { name: "New admin key" }).click();
  await page.getByRole("dialog", { name: "New admin key" }).waitFor();
};
const openPermissions = async (page, open) => {
  await open(page);
  await page.getByRole("tab", { name: "Permissions" }).click();
  await page.getByRole("checkbox").first().waitFor();
};

export default [
  view("admin-keys", "/stargate/admin-keys", ready),
  view("admin-keys-detail", "/stargate/admin-keys", ready, openDetails),
  view("admin-keys-create", "/stargate/admin-keys", ready, openCreate),
  view("admin-keys-permissions", "/stargate/admin-keys", ready, (page) =>
    openPermissions(page, openDetails),
  ),
  view("admin-keys-create-permissions", "/stargate/admin-keys", ready, (page) =>
    openPermissions(page, openCreate),
  ),
  view(
    "admin-keys-revoke-confirmation",
    "/stargate/admin-keys",
    ready,
    async (page) => {
      await openDetails(page);
      await page.getByRole("button", { name: "Revoke", exact: true }).click();
      await page.getByText("Revoke this admin key?", { exact: true }).waitFor();
    },
  ),
];
