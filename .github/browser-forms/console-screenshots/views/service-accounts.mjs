import { view, openRow } from "./shared.mjs";

const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Service Accounts", exact: true })
    .waitFor();
  await page
    .getByRole("cell", { name: "Catalog Publisher", exact: true })
    .waitFor();
};
const openDetails = (page) => openRow(page, "Catalog Publisher");

export default [
  view("service-accounts", "/stargate/service-accounts", ready),
  view(
    "service-accounts-detail",
    "/stargate/service-accounts",
    ready,
    openDetails,
  ),
  view(
    "service-accounts-create",
    "/stargate/service-accounts",
    ready,
    async (page) => {
      await page.getByRole("button", { name: "New Service Account" }).click();
      await page.getByRole("dialog", { name: "New Service Account" }).waitFor();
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
