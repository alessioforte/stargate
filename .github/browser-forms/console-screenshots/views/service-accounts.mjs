import { view, openRow } from "./shared.mjs";
const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Service Accounts", exact: true })
    .waitFor();
  await page
    .getByRole("cell", { name: "Catalog Publisher", exact: true })
    .waitFor();
};
export default [
  view("service-accounts", "/stargate/service-accounts", ready),
  view("service-accounts-detail", "/stargate/service-accounts", ready, (page) =>
    openRow(page, "Catalog Publisher"),
  ),
];
