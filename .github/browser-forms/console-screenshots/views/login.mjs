import { view } from "./shared.mjs";
export default [
  view("login", "/auth/login", async (page) => {
    await page.locator('input[name="username"]').waitFor();
    await page.getByRole("button", { name: "Sign In", exact: true }).waitFor();
  }),
];
