import { view, openRow } from "./shared.mjs";

const ready = async (page) => {
  await page.getByRole("heading", { name: "API Keys", exact: true }).waitFor();
  await page
    .getByRole("cell", { name: "Mira development", exact: true })
    .waitFor();
};
const openDetails = (page) => openRow(page, "Mira development");
const openCreate = async (page) => {
  await page.getByRole("button", { name: "New API Key" }).click();
  await page.getByRole("dialog", { name: "New API Key" }).waitFor();
};
const openAttributes = async (page, open) => {
  await open(page);
  await page.getByRole("tab", { name: "Attributes" }).click();
  await page.locator('[role="dialog"] .cm-content').waitFor();
};

export default [
  view("api-keys", "/stargate/api-keys", ready),
  view("api-keys-detail", "/stargate/api-keys", ready, openDetails),
  view("api-keys-create", "/stargate/api-keys", ready, openCreate),
  view("api-keys-attributes", "/stargate/api-keys", ready, (page) =>
    openAttributes(page, openDetails),
  ),
  view("api-keys-create-attributes", "/stargate/api-keys", ready, (page) =>
    openAttributes(page, openCreate),
  ),
  view(
    "api-keys-delete-confirmation",
    "/stargate/api-keys",
    ready,
    async (page) => {
      await openDetails(page);
      await page
        .getByRole("button", { name: "Delete API key", exact: true })
        .click();
      await page.getByPlaceholder("delete").waitFor();
    },
  ),
  view(
    "api-keys-revoke-confirmation",
    "/stargate/api-keys",
    ready,
    async (page) => {
      await openDetails(page);
      await page.getByRole("button", { name: "Revoke", exact: true }).click();
      await page.getByText("Revoke this API key?", { exact: true }).waitFor();
    },
  ),
];
