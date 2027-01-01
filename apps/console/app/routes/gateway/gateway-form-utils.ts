import type { JsonValue } from "@/services/types";
import { identity, typedText, type FormFields } from "./form-edits";
import type { HeaderValueRow } from "./header-value-rows";

export interface GatewayNamedFormProps {
  /** Creating an object, or editing one that is already in the draft. */
  creating: boolean;
  existingNames: string[];
  opened: boolean;
  sectionLabel: string;
  selectedName: string;
  selectedValue: JsonValue | null;
  onApply: (previousName: string, nextName: string, value: JsonValue) => void;
  onClose: () => void;
  onDelete: (name: string) => void;
}

export function getObjectNameErrorKey(
  name: string,
  selectedName: string,
  existingNames: string[],
) {
  if (!name) return "objectNameRequired";
  if (name !== selectedName && existingNames.includes(name)) {
    return "duplicateObjectName";
  }

  return null;
}

export function positiveInteger(
  value: number | string,
  max = Number.MAX_SAFE_INTEGER,
) {
  const numberValue = Number(value);
  return Number.isInteger(numberValue) && numberValue > 0 && numberValue <= max
    ? numberValue
    : null;
}

export function optionalPositiveInteger(
  value: number | string,
  max = Number.MAX_SAFE_INTEGER,
) {
  if (value === "") return undefined;
  return positiveInteger(value, max);
}

export function nameOptions(names: string[]) {
  return names
    .filter((name) => name.trim())
    .map((name) => ({ value: name, label: name }));
}

export function validateHeaders(rows: HeaderValueRow[]) {
  return rows.some((row) => !row.name.trim() && row.value.trim())
    ? "headerNameRequired"
    : null;
}

/** Skips the rows left blank. */
export function headersToFields(rows: HeaderValueRow[]): FormFields[] {
  return rows
    .filter((row) => row.name.trim())
    .map((row) => ({
      [identity]: row.id,
      name: typedText(row.name),
      value: row.value,
    }));
}
