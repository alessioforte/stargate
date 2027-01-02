import { StrictMode, type ReactNode } from "react";
import { MantineProvider, type MantineColorSchemeManager } from "@mantine/core";
import { Notifications } from "@mantine/notifications";
import { defaultColorScheme, theme } from "./theme";
import { saveColorScheme } from "@/lib/preferences";

const colorSchemeManager: MantineColorSchemeManager = {
  get: (fallback) => {
    if (typeof document === "undefined") return fallback;
    const value = document.documentElement.getAttribute(
      "data-mantine-color-scheme",
    );
    return value === "light" || value === "dark" ? value : fallback;
  },
  set: (value) => {
    if (value === "light" || value === "dark") saveColorScheme(value);
  },
  subscribe: () => {},
  unsubscribe: () => {},
  clear: () => {},
};

/** Providers shared by the browser entry and the build-time prerender. */
export function AppProviders({ children }: { children: ReactNode }) {
  return (
    <StrictMode>
      <MantineProvider
        theme={theme}
        defaultColorScheme={defaultColorScheme}
        colorSchemeManager={colorSchemeManager}
      >
        <Notifications position="bottom-right" />
        {children}
      </MantineProvider>
    </StrictMode>
  );
}
