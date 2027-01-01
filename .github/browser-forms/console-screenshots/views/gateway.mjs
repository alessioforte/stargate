import { view, openRow } from "./shared.mjs";

const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Gateway configuration", exact: true })
    .waitFor();
  await page.getByRole("cell", { name: "catalog", exact: true }).waitFor();
};

const openSection = async (page, section, name) => {
  await page.getByRole("tab", { name: new RegExp(`^${section}`) }).click();
  await page.getByRole("cell", { name, exact: true }).first().waitFor();
};

const openObject = async (page, section, name) => {
  await openSection(page, section, name);
  await openRow(page, name);
};

const gatewayView = (name, actions) =>
  view(name, "/stargate/gateway", ready, actions);

export default [
  gatewayView("gateway"),
  ...[
    ["Limits", "standard"],
    ["Upstreams", "catalog"],
    ["Services", "catalog"],
    ["Middlewares", "strip-api"],
    ["Policies", "signed-in"],
    ["Routers", "catalog"],
  ].map(([section, name]) =>
    gatewayView(`gateway-${section.toLowerCase()}`, (page) =>
      openSection(page, section, name),
    ),
  ),
  gatewayView("gateway-limits-panel", (page) =>
    openObject(page, "Limits", "standard"),
  ),
  gatewayView("gateway-upstreams-panel", (page) =>
    openObject(page, "Upstreams", "catalog"),
  ),
  gatewayView("gateway-services-panel", (page) =>
    openObject(page, "Services", "catalog"),
  ),
  gatewayView("gateway-services-direct-response", (page) =>
    openObject(page, "Services", "maintenance"),
  ),
  gatewayView("gateway-services-body", async (page) => {
    await openObject(page, "Services", "maintenance");
    await page.getByRole("tab", { name: "Response body" }).click();
    await page.locator('[role="dialog"] .cm-content').waitFor();
  }),
  gatewayView("gateway-middlewares-panel", (page) =>
    openObject(page, "Middlewares", "request-origin"),
  ),
  gatewayView("gateway-policies-panel", (page) =>
    openObject(page, "Policies", "standard-rate"),
  ),
  gatewayView("gateway-policies-auth", (page) =>
    openObject(page, "Policies", "signed-in"),
  ),
  gatewayView("gateway-detail", (page) => openRow(page, "catalog")),
  gatewayView("gateway-create", async (page) => {
    await page.getByRole("button", { name: "New object" }).click();
    await page.getByRole("dialog").waitFor();
  }),
  gatewayView("gateway-delete-confirmation", async (page) => {
    await openRow(page, "catalog");
    await page.getByRole("button", { name: "Delete object" }).click();
    await page.getByText("Delete this object from the draft?").waitFor();
  }),
];
