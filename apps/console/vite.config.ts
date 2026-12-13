import { fileURLToPath, URL } from "node:url";
import { defineConfig, loadEnv } from "vite";
import react from "@vitejs/plugin-react";

const appRoot = fileURLToPath(new URL(".", import.meta.url));
const envPrefix = "VITE_";
const fontFile = /\.(?:woff2?|ttf|otf)$/i;

function normalizeBasePath(value: string | undefined) {
  const trimmed = value?.trim().replace(/^\/+|\/+$/g, "");
  return trimmed ? `/${trimmed}/` : "/";
}

// https://vite.dev/config/
export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, appRoot, envPrefix);
  const basePath = normalizeBasePath(env.VITE_BASE_PATH ?? "/stargate");

  return {
    base: basePath,
    envDir: appRoot,
    plugins: [react()],
    envPrefix,
    build: {
      outDir: "../../.stargate/apps/console",
      emptyOutDir: true,
      // Web fonts stay as separate files: the CSP allows only `font-src 'self'`,
      // so a data: URI would be blocked and its glyphs would never load.
      assetsInlineLimit: (filePath: string) =>
        fontFile.test(filePath) ? false : undefined,
      rolldownOptions: {
        output: {
          codeSplitting: {
            groups: [
              {
                name: "react",
                test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/,
                priority: 30,
              },
              {
                name: "mantine",
                test: /node_modules[\\/]@mantine[\\/]/,
                priority: 20,
              },
              {
                name: "editor",
                test: /node_modules[\\/](@codemirror|@lezer|@uiw)[\\/]/,
                priority: 20,
              },
              {
                name: "icons",
                test: /node_modules[\\/]react-icons[\\/]/,
                priority: 20,
              },
              {
                name: "dates",
                test: /node_modules[\\/]date-fns[\\/]/,
                priority: 20,
              },
              {
                name: "router",
                test: /node_modules[\\/]react-router[\\/]/,
                priority: 20,
              },
              {
                name: "table",
                test: /node_modules[\\/]@tanstack[\\/]/,
                priority: 20,
              },
              {
                name: "http",
                test: /node_modules[\\/](axios|follow-redirects|form-data)[\\/]/,
                priority: 20,
              },
              {
                name: "state",
                test: /node_modules[\\/]zustand[\\/]/,
                priority: 20,
              },
              {
                name: "vendor",
                test: /node_modules[\\/]/,
                priority: 10,
              },
            ],
          },
        },
      },
    },
    resolve: {
      alias: {
        "@": appRoot,
      },
    },
    server: {
      port: 3011,
      // The Console reads its runtime configuration from the server and calls
      // `/admin` on its own origin: both come from the local Stargate.
      proxy: {
        "/admin": "http://localhost:5050",
        [`${basePath}config.json`]: "http://localhost:5050",
      },
    },
    preview: {
      port: 3011,
    },
  };
});
