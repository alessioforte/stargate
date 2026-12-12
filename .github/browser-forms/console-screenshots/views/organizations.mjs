import { view, openRow } from "./shared.mjs";
const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Organizations", exact: true })
    .waitFor();
  await page.getByRole("cell", { name: "North Meadow", exact: true }).waitFor();
};
export default [
  view("organizations", "/stargate/organizations", ready),
  view("organizations-detail", "/stargate/organizations", ready, (page, data) =>
    openRow(page, data.organizationName),
  ),
];
