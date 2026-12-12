import { view } from "./shared.mjs";
export default [
  view("sessions", "/stargate/sessions", async (page) => {
    await page
      .getByRole("heading", { name: "Sessions", exact: true })
      .waitFor();
    await page.getByRole("cell", { name: /mira.vale@example.com/ }).waitFor();
  }),
];
