// Prerenders the pages the provider sends browsers to into `<route>.html`
// after `vite build`, so they work without JavaScript (their forms post
// natively to /oauth/login and /oauth/logout/confirm) and hydrate when
// JavaScript runs. Also writes the presentation initializer as an external
// file in `assets/` and references it from every HTML entry, so the pages need
// no inline script and the Content-Security-Policy can stay `script-src 'self'`.
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { build, resolveConfig } from "vite";

const appRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);
const ssrOutDir = path.join(appRoot, "node_modules", ".prerender");
const ROOT_PLACEHOLDER = '<div id="root"></div>';
// Served by src/api/apps/auth.rs; keep the two lists in sync.
const PRERENDERED_ROUTES = ["login", "logout", "signed-out"];

const config = await resolveConfig({ root: appRoot }, "build", "production");
const outDir = path.resolve(config.root, config.build.outDir);
const basename = config.base.replace(/\/+$/, "") || "/";

await build({
  root: appRoot,
  logLevel: "warn",
  build: {
    ssr: "app/entry-server.tsx",
    outDir: ssrOutDir,
    emptyOutDir: true,
  },
});

const { render } = await import(
  pathToFileURL(path.join(ssrOutDir, "entry-server.js")).href
);

const indexPath = path.join(outDir, "index.html");
const template = fs.readFileSync(indexPath, "utf8");
if (!template.includes(ROOT_PLACEHOLDER)) {
  throw new Error(`${indexPath} has no ${ROOT_PLACEHOLDER}`);
}

const bootstrap = await build({
  configFile: false,
  logLevel: "warn",
  build: {
    write: false,
    minify: true,
    lib: {
      entry: path.join(appRoot, "app/appearance-init.ts"),
      name: "AuthAppearance",
      formats: ["iife"],
    },
  },
});
const schemeScript = bootstrap[0].output.find(
  (file) => file.type === "chunk",
).code;
const schemeHash = crypto
  .createHash("sha256")
  .update(schemeScript)
  .digest("hex")
  .slice(0, 12);
const schemeFile = `assets/color-scheme-${schemeHash}.js`;
fs.mkdirSync(path.join(outDir, "assets"), { recursive: true });
fs.writeFileSync(path.join(outDir, schemeFile), schemeScript);
const schemeTag = `<script src="${basename === "/" ? "/" : `${basename}/`}${schemeFile}"></script>`;
const withScheme = template.replace("</head>", `${schemeTag}</head>`);

fs.writeFileSync(indexPath, withScheme);
for (const route of PRERENDERED_ROUTES) {
  const routePath = `${basename === "/" ? "" : basename}/${route}`;
  const markup = await render(routePath, basename);
  fs.writeFileSync(
    path.join(outDir, `${route}.html`),
    withScheme.replace(ROOT_PLACEHOLDER, `<div id="root">${markup}</div>`),
  );
  console.log(
    `prerendered ${routePath} -> ${path.relative(appRoot, outDir)}/${route}.html`,
  );
}
fs.rmSync(ssrOutDir, { recursive: true, force: true });
