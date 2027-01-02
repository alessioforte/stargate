export type Language = "en" | "it";
export type ColorScheme = "light" | "dark";

interface Preferences {
  language?: Language;
  colorScheme?: ColorScheme;
}

interface FlowPreferences extends Preferences {
  id: string;
  returnTo?: string;
  manual: Preferences;
}

const FLOW_KEY = "stargate.auth.appearance";
const LANGUAGE_KEY = "stargate.auth.language";
const COLOR_SCHEME_KEY = "mantine-color-scheme-value";
let activeFlow: FlowPreferences | undefined;

export function preferredLanguage(
  value: string | null | undefined,
): Language | undefined {
  if (!value || value.length > 256) return undefined;
  for (const tag of value.split(" ")) {
    if (!/^[a-z]{2}(?:-[a-z0-9]{1,8})*$/i.test(tag)) continue;
    const language = tag.split("-")[0].toLowerCase();
    if (language === "en" || language === "it") return language;
  }
  return undefined;
}

function colorScheme(value: unknown): ColorScheme | undefined {
  return value === "light" || value === "dark" ? value : undefined;
}

function read(
  storage: "localStorage" | "sessionStorage",
  key: string,
): string | null {
  try {
    return window[storage].getItem(key);
  } catch {
    return null;
  }
}

function write(
  storage: "localStorage" | "sessionStorage",
  key: string,
  value: string,
) {
  try {
    window[storage].setItem(key, value);
  } catch {
    // Browser privacy settings may disable storage; this document still works.
  }
}

function readFlow(): FlowPreferences | undefined {
  try {
    const flow = JSON.parse(read("sessionStorage", FLOW_KEY) ?? "null");
    if (flow && typeof flow.id === "string") {
      return {
        id: flow.id,
        returnTo: typeof flow.returnTo === "string" ? flow.returnTo : undefined,
        language: preferredLanguage(flow.language),
        colorScheme: colorScheme(flow.colorScheme),
        manual: {
          language: preferredLanguage(flow.manual?.language),
          colorScheme: colorScheme(flow.manual?.colorScheme),
        },
      };
    }
  } catch {
    // A discarded draft has no presentation preferences.
  }
  return undefined;
}

export function resolvePreferences(
  manual: Preferences,
  parameters: Preferences,
  saved: Preferences,
  browser: Required<Preferences>,
): Required<Preferences> {
  return {
    language:
      manual.language ??
      parameters.language ??
      saved.language ??
      browser.language,
    colorScheme:
      manual.colorScheme ??
      parameters.colorScheme ??
      saved.colorScheme ??
      browser.colorScheme,
  };
}

/** Run outside React, before paint. Only normalized values reach the DOM. */
export function initializePreferences(): Required<Preferences> {
  const params = new URLSearchParams(window.location.search);
  const flow = params.get("flow");
  const flowId = flow && /^[a-z0-9_-]{1,128}$/i.test(flow) ? flow : undefined;
  const hasLocaleHint =
    !/\/logout\/?$/.test(window.location.pathname) && params.has("ui_locales");
  const hasHints = hasLocaleHint || params.has("color_scheme");
  const isLogin = /\/login\/?$/.test(window.location.pathname);
  const hasToken = params.has("token");
  const isEntry = isLogin || hasToken;
  const previous = activeFlow ?? readFlow();
  const returnTo = params.get("return_to") ?? undefined;
  const continuesLogin =
    previous &&
    !flowId &&
    !hasToken &&
    isLogin &&
    (returnTo !== undefined
      ? returnTo === previous.returnTo
      : params.has("error"));
  const id = continuesLogin
    ? previous.id
    : (flowId ??
      (hasHints || isEntry
        ? window.location.pathname + window.location.search
        : undefined));
  activeFlow =
    previous && (!id || id === previous.id)
      ? previous
      : { id: id ?? window.location.pathname, returnTo, manual: {} };
  if (hasLocaleHint)
    activeFlow.language = preferredLanguage(params.get("ui_locales"));
  if (params.has("color_scheme"))
    activeFlow.colorScheme = colorScheme(params.get("color_scheme"));
  write("sessionStorage", FLOW_KEY, JSON.stringify(activeFlow));

  const preferences = resolvePreferences(
    activeFlow.manual,
    activeFlow,
    {
      language: preferredLanguage(read("localStorage", LANGUAGE_KEY)),
      colorScheme: colorScheme(read("localStorage", COLOR_SCHEME_KEY)),
    },
    {
      language: preferredLanguage(navigator.languages.join(" ")) ?? "en",
      colorScheme: window.matchMedia("(prefers-color-scheme: dark)").matches
        ? "dark"
        : "light",
    },
  );
  document.documentElement.lang = preferences.language;
  document.documentElement.setAttribute(
    "data-mantine-color-scheme",
    preferences.colorScheme,
  );
  return preferences;
}

export function saveLanguage(language: Language) {
  activeFlow ??= readFlow() ?? { id: window.location.pathname, manual: {} };
  activeFlow.manual.language = language;
  write("sessionStorage", FLOW_KEY, JSON.stringify(activeFlow));
  write("localStorage", LANGUAGE_KEY, language);
  document.documentElement.lang = language;
}

export function saveColorScheme(value: ColorScheme) {
  activeFlow ??= readFlow() ?? { id: window.location.pathname, manual: {} };
  activeFlow.manual.colorScheme = value;
  write("sessionStorage", FLOW_KEY, JSON.stringify(activeFlow));
  write("localStorage", COLOR_SCHEME_KEY, value);
}
