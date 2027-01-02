import type { ApiMessageCatalog, ApiMessageParams } from "@/services/types";

type MessageGroup = "errors" | "messages";

export interface LocalizableApiMessage {
  code?: string;
  params?: ApiMessageParams;
}

/** A catalog reference stays translatable while a message is visible. */
export type MessageReference =
  | string
  | (LocalizableApiMessage & {
      group: MessageGroup;
      fallbackKey: string;
    });

export function apiMessage(
  response: LocalizableApiMessage,
  fallbackKey: string,
  group: MessageGroup = "errors",
): MessageReference {
  return { code: response.code, params: response.params, fallbackKey, group };
}

const catalogs = new Map<string, ApiMessageCatalog>();
const listeners = new Set<() => void>();
let version = 0;

export function subscribeToCatalogs(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export const catalogVersion = () => version;

function localeKey(locale: string) {
  return locale.toLowerCase().split("-")[0];
}

function interpolate(template: string, params?: ApiMessageParams) {
  if (!params) return template;

  return Object.entries(params).reduce(
    (message, [key, value]) =>
      message.replaceAll(`{{${key}}}`, value === null ? "" : String(value)),
    template,
  );
}

export function registerApiMessageCatalog(catalog: ApiMessageCatalog) {
  catalogs.set(localeKey(catalog.locale), catalog);
  version++;
  listeners.forEach((listener) => listener());
}

export function resolveApiMessage(
  locale: string,
  group: MessageGroup,
  response: LocalizableApiMessage,
  fallback: string,
) {
  const template = response.code
    ? catalogs.get(localeKey(locale))?.messages[group][response.code]
    : undefined;

  return interpolate(template ?? fallback, response.params);
}
