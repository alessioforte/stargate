import type { JsonValue } from "@/services/types";

/**
 * Marks the objects a form can replace or move: the type of a policy, the row of
 * a list. Edits only merge into the object they started from. JSON skips symbols.
 */
export const identity: unique symbol = Symbol("identity");

export type FormValue = JsonValue | undefined | FormValue[] | FormFields;

/**
 * What a form writes. An undefined field is unset; null switches a whole object
 * off, as in the configuration the server returns.
 */
export interface FormFields {
  [field: string]: FormValue;
  [identity]?: string;
}

function isFields(value: FormValue): value is FormFields {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isSame(a: FormValue, b: FormValue) {
  return JSON.stringify(a) === JSON.stringify(b);
}

function mergeEdits(
  source: FormValue,
  opened: FormValue,
  edited: FormValue,
): FormValue {
  if (isSame(opened, edited)) return source;
  if (isSame(source, opened)) return edited;

  if (Array.isArray(source) && Array.isArray(opened) && Array.isArray(edited)) {
    return edited.map((item) => {
      if (!isFields(item)) return item;
      const index = opened.findIndex(
        (row) => isFields(row) && row[identity] === item[identity],
      );
      return index < 0 ? item : mergeEdits(source[index], opened[index], item);
    });
  }

  const before = opened === undefined ? {} : opened;
  const after = edited === undefined ? {} : edited;
  if (!isFields(source) || !isFields(before) || !isFields(after)) return edited;
  if (before[identity] !== after[identity]) return edited;

  const merged = { ...source };
  for (const field of Object.keys({ ...before, ...after })) {
    const value = mergeEdits(source[field], before[field], after[field]);
    if (value === undefined) delete merged[field];
    else merged[field] = value;
  }
  return edited === undefined && Object.keys(merged).length === 0
    ? undefined
    : merged;
}

/**
 * Applies to `source` what changed in a form between `opened` and `edited`.
 * Everything else stays as it was, including what the form does not know.
 */
export function applyEdits(
  source: JsonValue,
  opened: FormFields,
  edited: FormFields,
) {
  return toJson(mergeEdits(source, opened, edited));
}

/** Drops unset fields and identities. */
export function toJson(value: FormValue): JsonValue {
  return JSON.parse(JSON.stringify(value)) as JsonValue;
}

/** An object that exists only while one of its fields is set. */
export function optionalFields(fields: FormFields) {
  return Object.values(fields).some((value) => value !== undefined)
    ? fields
    : undefined;
}

export function optionalText(value: string) {
  return value.trim() || undefined;
}

export function optionalNumber(value: number | string) {
  return value === "" ? undefined : Number(value);
}
