import { useEffect, useState } from "react";
import type { JsonValue } from "@/services/types";
import { applyEdits, toJson, type FormFields } from "./form-edits";
import {
  getObjectNameErrorKey,
  type GatewayNamedFormProps,
} from "./gateway-form-utils";

/** State of the object edited in the panel, until it is applied to the draft. */
export function useObjectForm<Values extends { name: string }>(
  {
    creating,
    existingNames,
    opened,
    selectedName,
    selectedValue,
    onApply,
  }: GatewayNamedFormProps,
  toValues: (name: string, value: JsonValue | null) => Values,
  /** The key of the first error in the values, if any. */
  validate: (values: Values) => string | null,
  toFields: (values: Values) => FormFields,
) {
  const [draft, setDraft] = useState(() => {
    const values = toValues(selectedName, selectedValue);
    return { initial: values, values };
  });
  // A new object on every failed attempt, so the message is brought into view.
  const [error, setError] = useState<{ key: string } | null>(null);

  // Start over on every open and object switch, so a discarded draft never comes
  // back. Never while closing: the exit transition keeps what was on screen.
  useEffect(() => {
    if (!opened) return;
    const values = toValues(selectedName, selectedValue);
    setDraft({ initial: values, values });
    setError(null);
  }, [opened, selectedName, selectedValue, toValues]);

  const setValues = (update: (current: Values) => Values) => {
    setDraft((current) => ({ ...current, values: update(current.values) }));
    setError(null);
  };

  const setField = <Key extends keyof Values>(key: Key, value: Values[Key]) =>
    setValues((current) => ({ ...current, [key]: value }));

  const apply = () => {
    const name = draft.values.name.trim();
    const errorKey =
      getObjectNameErrorKey(name, selectedName, existingNames) ??
      validate(draft.values);
    if (errorKey) {
      setError({ key: errorKey });
      return false;
    }

    const edited = toFields(draft.values);
    onApply(
      selectedName,
      name,
      creating
        ? toJson(edited)
        : applyEdits(selectedValue, toFields(draft.initial), edited),
    );
    return true;
  };

  return {
    apply,
    dirty: JSON.stringify(draft.values) !== JSON.stringify(draft.initial),
    error,
    initialName: draft.initial.name,
    setField,
    setValues,
    values: draft.values,
  };
}
