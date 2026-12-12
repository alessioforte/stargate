import { view } from "./shared.mjs";
export default [
  view("home", "/stargate/", async (page) => {
    await page.getByRole("heading", { name: /Welcome/ }).waitFor();
    await page
      .getByRole("heading", { name: "System health", exact: true })
      .waitFor();
  }),
];
