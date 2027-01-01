import type { JsonValue } from "@/services/types";
import { isRecord } from "./config-utils";
import {
  identity,
  typedText,
  type FormFields,
  type FormValue,
} from "./form-edits";
import {
  isMatchKind,
  pathOperatorOptions,
  valueOperatorOptions,
  type MatchKind,
  type PathOperator,
  type ValueOperator,
} from "./schema-options";

export interface MatchValues {
  id: string;
  kind: MatchKind;
  pathOperator: PathOperator;
  pathValue: string;
  methods: string[];
  name: string;
  valueOperator: ValueOperator;
  valueText: string;
  /** The operator loaded with a blank value, which is a mistake only when new. */
  blankOperator: PathOperator | ValueOperator | null;
  valueValues: string[];
  present: boolean;
  cidrs: string[];
  children: MatchValues[];
}

let matchId = 0;

export function createMatchValues(kind: MatchKind = "path"): MatchValues {
  matchId += 1;
  return {
    id: `match-${matchId}`,
    kind,
    pathOperator: "prefix",
    pathValue: "/",
    methods: ["GET"],
    name: "",
    valueOperator: "eq",
    valueText: "",
    blankOperator: null,
    valueValues: [],
    present: true,
    cidrs: [],
    children: [],
  };
}

function stringsToForm(value: JsonValue | undefined) {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === "string");
}

function valueMatchToForm(value: JsonValue | undefined) {
  const fallback = {
    valueOperator: "eq" as ValueOperator,
    valueText: "",
    valueValues: [],
    present: true,
  };

  if (!isRecord(value)) return fallback;

  for (const option of valueOperatorOptions) {
    const raw = value[option.value];
    // The server returns the operators that are not set as null.
    if (raw === undefined || raw === null) continue;

    if (option.value === "present") {
      return {
        ...fallback,
        valueOperator: option.value,
        present: typeof raw === "boolean" ? raw : true,
      };
    }

    if (option.value === "one_of") {
      return {
        ...fallback,
        valueOperator: option.value,
        valueValues: stringsToForm(raw),
      };
    }

    return {
      ...fallback,
      valueOperator: option.value,
      valueText: typeof raw === "string" ? raw : "",
      blankOperator: raw === "" ? option.value : null,
    };
  }

  return fallback;
}

function pathMatchToForm(value: JsonValue | undefined) {
  const fallback = {
    pathOperator: "prefix" as PathOperator,
    pathValue: "/",
  };

  if (!isRecord(value)) return fallback;

  for (const option of pathOperatorOptions) {
    const raw = value[option.value];
    if (typeof raw === "string") {
      return {
        pathOperator: option.value,
        pathValue: raw,
        blankOperator: raw.trim() ? null : option.value,
      };
    }
  }

  return fallback;
}

export function matchToFormValues(
  value: JsonValue | undefined | null,
): MatchValues {
  if (!isRecord(value)) return createMatchValues();

  const key = Object.keys(value).find(isMatchKind);
  if (!key) return createMatchValues();

  const match = createMatchValues(key);
  const raw = value[key];

  if (key === "all" || key === "any") {
    match.children = Array.isArray(raw)
      ? raw.map(matchToFormValues)
      : [createMatchValues()];
    return match;
  }

  if (key === "not") {
    match.children = [matchToFormValues(raw)];
    return match;
  }

  if (key === "method") {
    match.methods = stringsToForm(raw);
    return match;
  }

  if (key === "path") {
    return {
      ...match,
      ...pathMatchToForm(raw),
    };
  }

  if (key === "source_ip") {
    match.cidrs = isRecord(raw) ? stringsToForm(raw.cidrs) : [];
    return match;
  }

  if (key === "host") {
    return {
      ...match,
      ...valueMatchToForm(raw),
    };
  }

  if (key === "header" || key === "query" || key === "cookie") {
    return {
      ...match,
      name: isRecord(raw) && typeof raw.name === "string" ? raw.name : "",
      ...valueMatchToForm(raw),
    };
  }

  return match;
}

function validateValuePredicate(values: MatchValues) {
  switch (values.valueOperator) {
    case "present":
      return null;
    case "one_of":
      return values.valueValues.length ? null : "matchValuesRequired";
    default:
      return values.valueText || values.valueOperator === values.blankOperator
        ? null
        : "matchValueRequired";
  }
}

/** The key of the first error in the expression, if any. */
export function validateMatch(values: MatchValues): string | null {
  switch (values.kind) {
    case "all":
    case "any":
      if (values.children.length === 0) return "conditionsRequired";
      for (const child of values.children) {
        const errorKey = validateMatch(child);
        if (errorKey) return errorKey;
      }
      return null;
    case "not":
      return values.children[0]
        ? validateMatch(values.children[0])
        : "childConditionRequired";
    case "path":
      return values.pathValue.trim() ||
        values.pathOperator === values.blankOperator
        ? null
        : "matchValueRequired";
    case "method":
      return values.methods.length ? null : "methodsRequired";
    case "source_ip":
      return values.cidrs.length ? null : "cidrsRequired";
    case "host":
      return validateValuePredicate(values);
    case "header":
    case "query":
    case "cookie":
      return values.name.trim()
        ? validateValuePredicate(values)
        : "matcherNameRequired";
  }
}

function valuePredicate(values: MatchValues): FormFields {
  switch (values.valueOperator) {
    case "present":
      return { present: values.present };
    case "one_of":
      return { one_of: values.valueValues };
    default:
      return { [values.valueOperator]: values.valueText };
  }
}

function matchOperand(values: MatchValues): FormValue {
  switch (values.kind) {
    case "all":
    case "any":
      return values.children.map(formValuesToMatch);
    case "not":
      return values.children.map(formValuesToMatch)[0];
    case "path":
      return {
        [values.pathOperator]:
          values.pathOperator === "regex"
            ? values.pathValue
            : typedText(values.pathValue),
      };
    case "method":
      return values.methods;
    case "source_ip":
      return { cidrs: values.cidrs };
    case "host":
      return valuePredicate(values);
    case "header":
    case "query":
    case "cookie":
      return { name: typedText(values.name), ...valuePredicate(values) };
  }
}

export function formValuesToMatch(values: MatchValues): FormFields {
  return {
    [identity]: `${values.id}:${values.kind}`,
    [values.kind]: matchOperand(values),
  };
}
