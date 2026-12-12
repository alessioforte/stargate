import { view, openRow } from "./shared.mjs";

const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Organizations", exact: true })
    .waitFor();
  await page.getByRole("cell", { name: "North Meadow", exact: true }).waitFor();
};

const openDetails = (page, data) => openRow(page, data.organizationName);

const openAttributes = async (page, data) => {
  await openDetails(page, data);
  await page.getByRole("tab", { name: "Attributes" }).click();
  await page.locator('[role="dialog"] .cm-content').waitFor();
};

export default [
  view("organizations", "/stargate/organizations", ready),
  view("organizations-detail", "/stargate/organizations", ready, openDetails),
  view(
    "organizations-create",
    "/stargate/organizations",
    ready,
    async (page) => {
      await page.getByRole("button", { name: "New Organization" }).click();
      await page.getByRole("dialog").waitFor();
    },
  ),
  view(
    "organizations-attributes",
    "/stargate/organizations",
    ready,
    openAttributes,
  ),
  view(
    "organizations-delete-confirmation",
    "/stargate/organizations",
    ready,
    async (page, data) => {
      await openDetails(page, data);
      await page.getByRole("button", { name: "Delete organization" }).click();
      await page.getByPlaceholder("delete").waitFor();
    },
  ),
];
