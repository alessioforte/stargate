import { useEffect, useState } from "react";
import type { JsonValue } from "@/services/types";
import {
  getObjectNameErrorKey,
  type BuildResult,
  type GatewayNamedFormProps,
} from "./gateway-form-utils";

/** State of the object edited in the panel, until it is applied to the draft. */
export function useObjectForm<Values extends { name: string }>(
  {
    existingNames,
    opened,
    selectedName,
    selectedValue,
    onApply,
  }: GatewayNamedFormProps,
  toValues: (name: string, value: JsonValue | null) => Values,
  build: (values: Values) => BuildResult,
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
    const nameErrorKey = getObjectNameErrorKey(
      name,
      selectedName,
      existingNames,
    );
    if (nameErrorKey) {
      setError({ key: nameErrorKey });
      return false;
    }

    const result = build(draft.values);
    if (result.errorKey !== null) {
      setError({ key: result.errorKey });
      return false;
    }

    onApply(selectedName, name, result.value);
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
