import { view, openRow } from "./shared.mjs";

const ready = async (page) => {
  await page
    .getByRole("heading", { name: "OAuth Clients", exact: true })
    .waitFor();
  await page
    .getByRole("cell", { name: "Workspace Portal", exact: true })
    .waitFor();
};

const openClient = (name) => async (page) => {
  await openRow(page, name);
};

const openClientTab = (name, tab) => async (page) => {
  await openRow(page, name);
  await page.getByRole("tab", { name: tab, exact: true }).click();
};

export default [
  view("oauth-clients", "/stargate/oauth-clients", ready),
  view(
    "oauth-clients-detail",
    "/stargate/oauth-clients",
    ready,
    openClient("Workspace Portal"),
  ),
  view(
    "oauth-clients-confidential-detail",
    "/stargate/oauth-clients",
    ready,
    openClient("Ledger Desk"),
  ),
  view(
    "oauth-clients-endpoints",
    "/stargate/oauth-clients",
    ready,
    openClientTab("Workspace Portal", "Endpoints"),
  ),
  view(
    "oauth-clients-attributes",
    "/stargate/oauth-clients",
    ready,
    openClientTab("Workspace Portal", "Attributes"),
  ),
  view(
    "oauth-clients-create",
    "/stargate/oauth-clients",
    ready,
    async (page) => {
      await page
        .getByRole("button", { name: "New OAuth Client", exact: true })
        .click();
      await page.getByRole("dialog").waitFor();
    },
  ),
  view(
    "oauth-clients-delete-confirmation",
    "/stargate/oauth-clients",
    ready,
    async (page) => {
      await openRow(page, "Workspace Portal");
      await page
        .getByRole("button", { name: "Delete OAuth client", exact: true })
        .click();
      await page
        .getByText(/Delete the OAuth client Workspace Portal/)
        .waitFor();
    },
  ),
  view(
    "oauth-clients-rotate-confirmation",
    "/stargate/oauth-clients",
    ready,
    async (page) => {
      await openRow(page, "Ledger Desk");
      await page
        .getByRole("button", { name: "Rotate Secret", exact: true })
        .click();
      await page.getByText(/Rotate the secret for Ledger Desk/).waitFor();
    },
  ),
];
