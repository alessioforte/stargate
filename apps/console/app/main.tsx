import { MantineProvider } from "@mantine/core";
import { Notifications } from "@mantine/notifications";
import { createRoot } from "react-dom/client";
import { loadConsoleAppConfig } from "@/lib/env";
import App from "./app.tsx";
import "@mantine/core/styles.css";
import "@mantine/notifications/styles.css";
import "@fontsource-variable/inter";
import "@fontsource/jetbrains-mono/400.css";
import "@fontsource/jetbrains-mono/700.css";
import "./globals.css";
import { theme } from "./theme";

async function bootstrap() {
  // The runtime configuration decides where sign-in and the API live, so it
  // must be loaded before the first render makes any call.
  await loadConsoleAppConfig();

  createRoot(document.getElementById("root")!).render(
    <MantineProvider theme={theme} defaultColorScheme="auto">
      <Notifications position="bottom-right" />
      <App />
    </MantineProvider>,
  );
}

bootstrap().catch((error: unknown) => {
  const root = document.getElementById("root");
  if (!root) return;

  root.textContent =
    error instanceof Error
      ? `The Console could not start: ${error.message}`
      : "The Console could not start.";
});
