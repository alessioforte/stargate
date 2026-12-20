import { view } from "./shared.mjs";
export default [
  view("home", "/stargate/", async (page) => {
    await page.getByRole("heading", { name: /Welcome/ }).waitFor();
    await page
      .getByRole("heading", { name: "System health", exact: true })
      .waitFor();
    await page
      .getByRole("heading", { name: "Audit delivery", exact: true })
      .waitFor();
    await page.getByText("Pending events", { exact: true }).waitFor();
    await page
      .getByRole("heading", { name: "Sign-in options", exact: true })
      .waitFor();
  }),
];
