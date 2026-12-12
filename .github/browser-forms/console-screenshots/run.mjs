import { execFileSync } from "node:child_process";
import { mkdir, readdir } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { chromium } from "playwright";
import { options, widths } from "./options.mjs";
import { startRuntime, admin } from "./runtime.mjs";
import { writeReport } from "./report.mjs";
import { diagnosticText, watch, overflow } from "./diagnostics.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../../..");
const config = options(root);
const definitions = [];
for (const file of (await readdir(path.join(here, "views"))).sort()) {
  if (!file.endsWith(".mjs") || file === "shared.mjs") continue;
  definitions.push(
    ...(await import(pathToFileURL(path.join(here, "views", file)))).default,
  );
}
const names = definitions.map((view) => view.name);
if (new Set(names).size !== names.length)
  throw new Error("Duplicate view names");
const readmeNames = [
  "home",
  "users-detail",
  "gateway",
  "ace-document",
  "login",
];
const selected = config.readme ? readmeNames : (config.views ?? names);
for (const name of selected)
  if (!names.includes(name))
    throw new Error(`Unknown view: ${name}; choose ${names.join(",")}`);
const views = definitions.filter((view) => selected.includes(view.name));
const report = {
  source: execFileSync("git", ["rev-parse", "HEAD"], {
    cwd: root,
    encoding: "utf8",
  }).trim(),
  dirty: Boolean(
    execFileSync("git", ["status", "--porcelain"], {
      cwd: root,
      encoding: "utf8",
    }).trim(),
  ),
  captures: [],
};
await mkdir(config.output, { recursive: true });
await mkdir(config.images, { recursive: true });
let runtime;
let browser;
const controller = new AbortController();
const interrupt = () =>
  controller.abort(new Error("Screenshot run interrupted"));
process.on("SIGINT", interrupt);
process.on("SIGTERM", interrupt);
controller.signal.addEventListener("abort", () => {
  void browser?.close();
});
try {
  runtime = await startRuntime(root, controller.signal);
  // Useful for checking that simultaneous runs use different listeners and state.
  report.runtime = {
    port: runtime.port,
    healthPort: runtime.healthPort,
    smtpPort: runtime.smtpPort,
  };
  browser = await chromium.launch();
  report.browser = browser.version();
  for (const theme of config.themes) {
    for (const width of config.widths) {
      controller.signal.throwIfAborted();
      const matching = views.filter(
        (view) => view.themes.includes(theme) && view.widths.includes(width),
      );
      if (!matching.length) continue;
      const context = await newContext(theme, width);
      try {
        const page = await context.newPage();
        page.setDefaultTimeout(15000);
        if (matching.some((view) => view.name !== "login")) {
          const auth = { browserErrors: [], failedRequests: [] };
          const unwatch = watch(page, auth);
          try {
            await page.goto(`${runtime.origin}/stargate/`);
            await page.waitForURL(/\/auth\/login\?/);
            await page.locator('input[name="username"]').fill(admin.email);
            await page.locator('input[name="password"]').fill(admin.password);
            await page.locator('button[type="submit"]').click();
            await page.waitForURL(
              (url) =>
                url.origin === runtime.origin &&
                /^\/stargate\/?$/.test(url.pathname),
            );
            await page.getByRole("heading", { name: /Welcome/ }).waitFor();
            await settle(page);
          } finally {
            unwatch();
            report.authentication ??= [];
            report.authentication.push({ theme, width, ...auth });
          }
        }
        for (const view of matching) {
          controller.signal.throwIfAborted();
          // Login must remain anonymous even after the console OAuth sign-in.
          const anonymous =
            view.name === "login" ? await newContext(theme, width) : null;
          const target = anonymous ? await anonymous.newPage() : page;
          target.setDefaultTimeout(15000);
          const entry = {
            view: view.name,
            page: view.page,
            theme,
            width,
            file: null,
            overflow: null,
            browserErrors: [],
            failedRequests: [],
          };
          report.captures.push(entry);
          const unwatch = watch(target, entry);
          try {
            await target.goto(`${runtime.origin}${view.page}`);
            await view.ready(target, runtime.data);
            await view.actions(target, runtime.data);
            await settle(target);
            const actualTheme = await target
              .locator("html")
              .getAttribute("data-mantine-color-scheme");
            if (actualTheme !== theme)
              throw new Error(`Expected ${theme} theme, got ${actualTheme}`);
            entry.overflow = await overflow(target);
            const filename = config.readme
              ? `${view.name}-${theme}.png`
              : `${view.name}-${theme}-${width}.png`;
            const imagePath = path.join(config.images, filename);
            await target.screenshot({
              path: imagePath,
              fullPage: true,
              animations: "disabled",
            });
            entry.file = path.relative(config.output, imagePath);
            console.log(
              `${view.name} ${theme} ${width}: ${entry.overflow.pixels}px overflow, ${entry.browserErrors.length} browser errors, ${entry.failedRequests.length} failed requests`,
            );
          } catch (error) {
            entry.error = diagnosticText(error.message);
            console.error(`${view.name} ${theme} ${width}: ${entry.error}`);
            process.exitCode = 1;
          } finally {
            unwatch();
            await anonymous?.close();
          }
        }
      } finally {
        await context.close();
      }
    }
  }
} catch (error) {
  report.error = diagnosticText(error.message);
  console.error(report.error);
  if (runtime) console.error(runtime.logs());
  process.exitCode = 1;
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      await runtime?.close();
    } finally {
      process.off("SIGINT", interrupt);
      process.off("SIGTERM", interrupt);
      await writeReport(config.output, report);
    }
  }
}

async function newContext(theme, width) {
  const context = await browser.newContext({
    viewport: widths[width],
    colorScheme: theme,
    locale: "en-US",
    timezoneId: "UTC",
    reducedMotion: "reduce",
  });
  await context.addInitScript(
    ({ theme }) => {
      localStorage.setItem("mantine-color-scheme-value", theme);
      localStorage.setItem("settings", JSON.stringify({ language: "en" }));
    },
    { theme },
  );
  return context;
}

async function settle(page) {
  await page.waitForLoadState("networkidle");
  await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise((resolve) =>
      requestAnimationFrame(() => requestAnimationFrame(resolve)),
    );
  });
}
