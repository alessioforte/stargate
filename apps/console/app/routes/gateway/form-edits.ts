import type { JsonValue } from "@/services/types";

/**
 * Marks the objects a form can replace or move: the type of a policy, the row of
 * a list. Edits only merge into the object they started from. JSON skips symbols.
 */
export const identity: unique symbol = Symbol("identity");

/**
 * Text whose surrounding spaces mean nothing. It is compared as typed, so that
 * removing a space is an edit, and written without them.
 */
class TypedText {
  readonly typed: string;

  constructor(typed: string) {
    this.typed = typed;
  }

  toJSON() {
    return this.typed.trim();
  }
}

export type FormValue =
  | JsonValue
  | undefined
  | TypedText
  | FormValue[]
  | FormFields;

/**
 * What a form writes. An undefined field is unset; null switches it off, as in
 * the configuration the server returns, whatever it was before.
 */
export interface FormFields {
  [field: string]: FormValue;
  [identity]?: string;
}

interface Original {
  source: FormFields;
  opened: FormFields;
}

function isFields(value: FormValue): value is FormFields {
  return (
    typeof value === "object" &&
    value !== null &&
    !Array.isArray(value) &&
    !(value instanceof TypedText)
  );
}

function mapFields(
  fields: FormFields,
  change: (value: FormValue) => FormValue,
): FormFields {
  return Object.fromEntries(
    Object.entries(fields).map(([field, value]) => [field, change(value)]),
  );
}

/** The text as typed and the identities, both of which the JSON leaves out. */
function asTyped(value: FormValue): FormValue {
  if (value instanceof TypedText) return value.typed;
  if (Array.isArray(value)) return value.map(asTyped);
  if (!isFields(value)) return value;
  return { identity: value[identity], fields: mapFields(value, asTyped) };
}

/** A row replaced by another with the same values is a change. */
function isSame(opened: FormValue, edited: FormValue) {
  return JSON.stringify(asTyped(opened)) === JSON.stringify(asTyped(edited));
}

/** The marked objects of a form as it was opened, with the source of each. */
function findOriginals(
  source: FormValue,
  opened: FormValue,
  originals = new Map<string | undefined, Original>(),
) {
  if (Array.isArray(source) && Array.isArray(opened)) {
    opened.forEach((item, index) =>
      findOriginals(source[index], item, originals),
    );
  } else if (isFields(source) && isFields(opened)) {
    if (opened[identity]) originals.set(opened[identity], { source, opened });
    for (const field of Object.keys(opened)) {
      findOriginals(source[field], opened[field], originals);
    }
  }
  return originals;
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
  const originals = findOriginals(source, opened);

  const merge = (
    source: FormValue,
    opened: FormValue,
    edited: FormValue,
  ): FormValue => {
    if (isSame(opened, edited)) return source;

    const before = opened === undefined ? {} : opened;
    const after = edited === undefined ? {} : edited;
    if (
      !isFields(source) ||
      !isFields(before) ||
      !isFields(after) ||
      before[identity] !== after[identity]
    ) {
      return replace(edited);
    }

    const merged = { ...source };
    for (const field of Object.keys({ ...before, ...after })) {
      const value = merge(source[field], before[field], after[field]);
      if (value === undefined) delete merged[field];
      else merged[field] = value;
    }
    return edited === undefined && Object.keys(merged).length === 0
      ? undefined
      : merged;
  };

  /** A new value, where the objects that come from the source keep their own. */
  const replace = (value: FormValue): FormValue => {
    if (Array.isArray(value)) return value.map(move);
    return isFields(value) ? mapFields(value, move) : value;
  };

  const move = (value: FormValue): FormValue => {
    const original = isFields(value) && originals.get(value[identity]);
    return original
      ? merge(original.source, original.opened, value)
      : replace(value);
  };

  return toJson(merge(source, opened, edited));
}

/** Writes the fields as JSON, without the unset ones and the identities. */
export function toJson(value: FormValue): JsonValue {
  return JSON.parse(JSON.stringify(value)) as JsonValue;
}

/** An object that exists only while one of its fields is set. */
export function optionalFields(fields: FormFields) {
  return Object.values(fields).some((value) => value !== undefined)
    ? fields
    : undefined;
}

export function typedText(value: string) {
  return new TypedText(value);
}

export function optionalText(value: string) {
  return value.trim() ? typedText(value) : undefined;
}

export function optionalNumber(value: number | string) {
  return value === "" ? undefined : Number(value);
}
