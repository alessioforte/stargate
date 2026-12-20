import { view } from "./shared.mjs";

const ready = async (page) => {
  await page.getByRole("heading", { name: "Audits", exact: true }).waitFor();
  await page
    .getByRole("cell", { name: /oauth_client.*created/i, exact: true })
    .first()
    .waitFor();
  await page.getByText("Dead-lettered", { exact: true }).first().waitFor();
};

// The seeded rows are newest first: pending, two published, a known
// rejection, a duplicate, a rejection with an unknown code, then archived.
const openEvent =
  (status, index = 0) =>
  async (page) => {
    await page
      .getByRole("row")
      .filter({ has: page.getByText(status, { exact: true }) })
      .nth(index)
      .getByRole("button")
      .last()
      .click();
    await page.getByRole("dialog").waitFor();
  };

const filterRejected = async (page) => {
  await page.getByPlaceholder("Status").click();
  await page.getByRole("option", { name: "Dead-lettered" }).click();
  await page
    .getByRole("table")
    .getByText("Archived", { exact: true })
    .first()
    .waitFor({ state: "detached" });
  // Reopen the list to show every state next to the filtered rows.
  await page.getByPlaceholder("Status").click();
  await page.getByRole("option", { name: "Archived" }).waitFor();
};

export default [
  view("audits", "/stargate/audits", ready),
  view("audits-filter", "/stargate/audits", ready, filterRejected),
  view("audits-detail", "/stargate/audits", ready, openEvent("Dead-lettered")),
  view(
    "audits-detail-unknown-reason",
    "/stargate/audits",
    ready,
    openEvent("Dead-lettered", 1),
  ),
  view(
    "audits-detail-pending",
    "/stargate/audits",
    ready,
    openEvent("Pending"),
  ),
  view(
    "audits-detail-published",
    "/stargate/audits",
    ready,
    openEvent("Published", 1),
  ),
  view(
    "audits-detail-archived",
    "/stargate/audits",
    ready,
    openEvent("Archived"),
  ),
  view("audits-payload", "/stargate/audits", ready, async (page) => {
    await openEvent("Pending")(page);
    await page.getByRole("tab", { name: "Payload" }).click();
    await page.locator('[role="dialog"] .cm-content').waitFor();
  }),
];
