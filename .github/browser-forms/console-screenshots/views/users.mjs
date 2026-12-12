import { view, openRow } from "./shared.mjs";
const ready = async (page) => {
  await page.getByRole("heading", { name: "Users", exact: true }).waitFor();
  await page
    .getByRole("cell", { name: "mira.vale@example.com", exact: true })
    .waitFor();
  await page
    .getByRole("cell", { name: "ada.wren@example.com", exact: true })
    .waitFor();
};
export default [
  view("users", "/stargate/users", ready),
  view("users-detail", "/stargate/users", ready, async (page, data) => {
    await openRow(page, data.userEmail);
    await page
      .getByRole("dialog")
      .getByText("North Meadow", { exact: true })
      .waitFor();
  }),
];
