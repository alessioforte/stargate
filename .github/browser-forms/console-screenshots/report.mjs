import { writeFile } from "node:fs/promises";
import path from "node:path";

export async function writeReport(output, report) {
  await writeFile(
    path.join(output, "report.json"),
    `${JSON.stringify(report, null, 2)}\n`,
  );
  const lines = [
    "# Console screenshot report",
    "",
    `Source: \`${report.source}\`. Chromium: ${report.browser ?? "not started"}.`,
    "",
    "Diagnostics describe the supplied app build. Existing UI defects are recorded, not repaired by this tool.",
    "",
    "| View | Theme | Width | File | Horizontal overflow | Browser errors | Failed requests | Reached |",
    "| :-- | :-- | :-- | :-- | :-- | --: | --: | :-- |",
    ...report.captures.map(
      (entry) =>
        `| ${entry.view} | ${entry.theme} | ${entry.width} | ${entry.file ? `[PNG](${entry.file})` : "—"} | ${entry.overflow ? `${entry.overflow.pixels}px` : "—"} | ${entry.browserErrors.length} | ${entry.failedRequests.length} | ${entry.error ? "no" : "yes"} |`,
    ),
    "",
    "See report.json for error messages, failing requests and overflow elements.",
  ];
  const errors = [
    ...new Set(report.captures.flatMap((entry) => entry.browserErrors)),
  ];
  if (errors.length) {
    lines.push(
      "",
      "Observed browser errors:",
      "",
      ...errors.map((error) => `- ${error.replaceAll("\n", " ")}`),
    );
  }
  if (report.error) lines.push("", `Setup/run failure: ${report.error}`);
  await writeFile(path.join(output, "report.md"), `${lines.join("\n")}\n`);
}
