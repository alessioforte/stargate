import { view, openRow } from "./shared.mjs";
const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Admin Keys", exact: true })
    .waitFor();
  await page
    .getByRole("cell", { name: "Directory manager", exact: true })
    .waitFor();
};
export default [
  view("admin-keys", "/stargate/admin-keys", ready),
  view("admin-keys-detail", "/stargate/admin-keys", ready, (page) =>
    openRow(page, "Directory manager"),
  ),
];
