import { view } from "./shared.mjs";
const ready = async (page) => {
  await page.getByRole("heading", { name: "Audits", exact: true }).waitFor();
  await page
    .getByRole("cell", { name: /oauth_client.*created/i, exact: true })
    .first()
    .waitFor();
};
export default [
  view("audits", "/stargate/audits", ready),
  view("audits-detail", "/stargate/audits", ready, async (page) => {
    await page
      .getByRole("row")
      .filter({ hasText: /oauth_client.*created/i })
      .first()
      .getByRole("button")
      .last()
      .click();
    await page.getByRole("dialog").waitFor();
  }),
];
