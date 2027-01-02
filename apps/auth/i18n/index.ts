import {
  createContext,
  createElement,
  useCallback,
  useContext,
  useSyncExternalStore,
  type ReactNode,
} from "react";
import en from "./locales/en.json";
import it from "./locales/it.json";
import {
  catalogVersion,
  resolveApiMessage,
  subscribeToCatalogs,
  type MessageReference,
} from "./api-messages";

const messages = {
  en,
  it,
} as const;

type Locale = keyof typeof messages;
type TranslationValues = Record<string, string | number>;
const LanguageContext = createContext<Locale>("en");

function normalizeLocale(locale: string): Locale {
  return locale === "it" ? "it" : "en";
}

function resolveMessage(source: object, key: string): string | null {
  const value = key.split(".").reduce<unknown>((current, part) => {
    if (!current || typeof current !== "object") return undefined;
    return (current as Record<string, unknown>)[part];
  }, source);

  return typeof value === "string" ? value : null;
}

function interpolate(message: string, values?: TranslationValues) {
  if (!values) return message;

  return Object.entries(values).reduce(
    (text, [key, value]) => text.replaceAll(`{{${key}}}`, String(value)),
    message,
  );
}

export function translate(
  locale: string,
  key: MessageReference,
  values?: TranslationValues,
): string {
  if (typeof key !== "string") {
    return resolveApiMessage(
      locale,
      key.group,
      key,
      translate(locale, key.fallbackKey),
    );
  }
  const normalizedLocale = normalizeLocale(locale);
  const message =
    resolveMessage(messages[normalizedLocale], key) ??
    resolveMessage(messages.en, key) ??
    key;

  return interpolate(message, values);
}

export function useTranslations() {
  const language = useContext(LanguageContext);
  const version = useSyncExternalStore(
    subscribeToCatalogs,
    catalogVersion,
    () => 0,
  );

  return useCallback(
    (key: MessageReference, values?: TranslationValues) =>
      translate(language, key, values),
    [language, version],
  );
}

export function TranslationProvider({
  children,
  language,
}: {
  children: ReactNode;
  language: string;
}) {
  return createElement(
    LanguageContext.Provider,
    { value: normalizeLocale(language) },
    children,
  );
}
