import { view } from "./shared.mjs";

const ready = async (page) => {
  await page.getByRole("heading", { name: "Audits", exact: true }).waitFor();
  await page
    .getByRole("cell", { name: /oauth_client.*created/i, exact: true })
    .first()
    .waitFor();
};

const openDetail = async (page) => {
  await page
    .getByRole("row")
    .filter({ hasText: /oauth_client.*created/i })
    .first()
    .getByRole("button")
    .last()
    .click();
  await page.getByRole("dialog").waitFor();
};

export default [
  view("audits", "/stargate/audits", ready),
  view("audits-detail", "/stargate/audits", ready, openDetail),
  view("audits-payload", "/stargate/audits", ready, async (page) => {
    await openDetail(page);
    await page.getByRole("tab", { name: "Payload" }).click();
    await page.locator('[role="dialog"] .cm-content').waitFor();
  }),
];
