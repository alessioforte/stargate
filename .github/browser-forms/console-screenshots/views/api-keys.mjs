import { view, openRow } from "./shared.mjs";
const ready = async (page) => {
  await page.getByRole("heading", { name: "API Keys", exact: true }).waitFor();
  await page
    .getByRole("cell", { name: "Mira development", exact: true })
    .waitFor();
};
export default [
  view("api-keys", "/stargate/api-keys", ready),
  view("api-keys-detail", "/stargate/api-keys", ready, (page) =>
    openRow(page, "Mira development"),
  ),
];
