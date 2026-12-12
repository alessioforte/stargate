import { view } from "./shared.mjs";
const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Access Control Policies", exact: true })
    .waitFor();
  await page.getByRole("cell", { name: "catalog:READ", exact: true }).waitFor();
};
export default [
  view("ace-rules", "/stargate/access-control-policies", ready),
  ...["Document", "Evaluator", "Capabilities"].map((tab) =>
    view(
      `ace-${tab.toLowerCase()}`,
      "/stargate/access-control-policies",
      ready,
      async (page) => {
        await page.getByRole("tab", { name: tab, exact: true }).click();
        await page.getByRole("tabpanel").waitFor();
        if (tab === "Document")
          await page
            .locator(".cm-content")
            .getByText("catalog-read", { exact: false })
            .waitFor();
      },
    ),
  ),
];
