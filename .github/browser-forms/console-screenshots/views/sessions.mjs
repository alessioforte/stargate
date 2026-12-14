import { view } from "./shared.mjs";

const ready = async (page) => {
  await page.getByRole("heading", { name: "Sessions", exact: true }).waitFor();
  await page.getByRole("cell", { name: /mira.vale@example.com/ }).waitFor();
};

export default [
  view("sessions", "/stargate/sessions", ready),
  view("sessions-confirm", "/stargate/sessions", ready, async (page) => {
    await page
      .getByRole("button", { name: "Revoke session", exact: true })
      .first()
      .click();
    await page.getByRole("dialog").waitFor();
  }),
  view("sessions-revoke-all", "/stargate/sessions", ready, async (page) => {
    const row = page
      .getByRole("row")
      .filter({ hasText: "leo.rowan@example.com" });
    await row
      .getByRole("button", { name: "Revoke all user sessions", exact: true })
      .click();
    await page.getByRole("dialog").waitFor();
  }),
];
