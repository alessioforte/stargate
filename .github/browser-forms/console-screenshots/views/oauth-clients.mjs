import { view, openRow } from "./shared.mjs";
const ready = async (page) => {
  await page
    .getByRole("heading", { name: "OAuth Clients", exact: true })
    .waitFor();
  await page
    .getByRole("cell", { name: "Workspace Portal", exact: true })
    .waitFor();
};
export default [
  view("oauth-clients", "/stargate/oauth-clients", ready),
  view("oauth-clients-detail", "/stargate/oauth-clients", ready, (page) =>
    openRow(page, "Workspace Portal"),
  ),
];
