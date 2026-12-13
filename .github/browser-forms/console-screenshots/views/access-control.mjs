import { view } from "./shared.mjs";

const path = "/stargate/access-control-policies";

const ready = async (page) => {
  await page
    .getByRole("heading", { name: "Access Control Policies", exact: true })
    .waitFor();
  await page.getByRole("cell", { name: "catalog:READ", exact: true }).waitFor();
};

const openTab = async (page, tab) => {
  await page.getByRole("tab", { name: tab, exact: true }).click();
  await page.getByRole("tabpanel").waitFor();
};

const openDocument = async (page) => {
  await openTab(page, "Document");
  await page
    .locator(".cm-content")
    .getByText("catalog-read", { exact: false })
    .waitFor();
};

const evaluate = async (page, tab, result) => {
  await openTab(page, tab);
  await page.getByRole("button", { name: "Evaluate", exact: true }).click();
  await result.waitFor();
};

export default [
  view("ace-rules", path, ready),
  view("ace-document", path, ready, openDocument),
  // Validating a draft reads the server's diagnostics and stores nothing.
  view("ace-document-diagnostics", path, ready, async (page) => {
    await openDocument(page);
    await page.locator(".cm-content").click();
    await page.keyboard.press("ControlOrMeta+Home");
    await page.keyboard.insertText("ALLOW incomplete\n");
    await page.getByRole("button", { name: "Validate draft" }).click();
    await page.getByRole("tabpanel").getByRole("alert").waitFor();
  }),
  view("ace-evaluator", path, ready, (page) => openTab(page, "Evaluator")),
  view("ace-evaluator-result", path, ready, (page) =>
    evaluate(page, "Evaluator", page.getByText("Allow count")),
  ),
  view("ace-capabilities", path, ready, (page) =>
    openTab(page, "Capabilities"),
  ),
  view("ace-capabilities-result", path, ready, (page) =>
    evaluate(
      page,
      "Capabilities",
      page.getByRole("cell", { name: "catalog", exact: true }),
    ),
  ),
];
