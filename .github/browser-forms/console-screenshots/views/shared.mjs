export const themes = ["light", "dark"];
export const widths = ["desktop", "phone"];

export function view(name, page, ready, actions = async () => {}) {
  return { name, page, ready, actions, themes, widths };
}

// The current detail action has no accessible name; scope it to a known row.
export async function openRow(page, text) {
  const row = page.getByRole("row").filter({ hasText: text });
  await row.getByRole("button").last().click();
  await page.getByRole("dialog").waitFor();
}
