import { view, openRow } from "./shared.mjs";

const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Service accounts", exact: true })
    .waitFor();
  await page
    .getByRole("cell", { name: "Catalog Publisher", exact: true })
    .waitFor();
};
const openDetails = (page) => openRow(page, "Catalog Publisher");

const openAttributes = async (page) => {
  await openDetails(page);
  await page.getByRole("tab", { name: "Attributes" }).click();
  await page.locator('[role="dialog"] .cm-content').waitFor();
};

export default [
  view("service-accounts", "/stargate/service-accounts", ready),
  view(
    "service-accounts-detail",
    "/stargate/service-accounts",
    ready,
    openDetails,
  ),
  view(
    "service-accounts-attributes",
    "/stargate/service-accounts",
    ready,
    openAttributes,
  ),
  view(
    "service-accounts-create",
    "/stargate/service-accounts",
    ready,
    async (page) => {
      await page.getByRole("button", { name: "New service account" }).click();
      await page.getByRole("dialog", { name: "New service account" }).waitFor();
    },
  ),
  view(
    "service-accounts-delete-confirmation",
    "/stargate/service-accounts",
    ready,
    async (page) => {
      await openDetails(page);
      await page
        .getByRole("button", { name: "Delete service account", exact: true })
        .click();
      await page.getByPlaceholder("delete").waitFor();
    },
  ),
];
