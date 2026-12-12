import { view, openRow } from "./shared.mjs";
const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Gateway Configuration", exact: true })
    .waitFor();
  await page.getByRole("cell", { name: "catalog", exact: true }).waitFor();
};
export default [
  view("gateway", "/stargate/gateway", ready),
  view("gateway-detail", "/stargate/gateway", ready, (page) =>
    openRow(page, "catalog"),
  ),
  ...[
    "Limits",
    "Upstreams",
    "Services",
    "Middlewares",
    "Policies",
    "Routers",
  ].map((tab) =>
    view(
      `gateway-${tab.toLowerCase()}`,
      "/stargate/gateway",
      ready,
      async (page) => {
        await page.getByRole("tab", { name: new RegExp(`^${tab}`) }).click();
        await page
          .getByRole("cell", {
            name:
              tab === "Limits"
                ? "standard"
                : tab === "Middlewares"
                  ? "strip-api"
                  : tab === "Policies"
                    ? "signed-in"
                    : "catalog",
            exact: true,
          })
          .first()
          .waitFor();
      },
    ),
  ),
];
