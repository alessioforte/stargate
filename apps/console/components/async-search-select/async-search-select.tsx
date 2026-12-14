import { useEffect, useState } from "react";
import {
  Combobox,
  Loader,
  ScrollArea,
  TextInput,
  useCombobox,
} from "@mantine/core";
import { useTranslations } from "@/i18n";

export interface AsyncSearchSelectOption {
  value: string;
  label: string;
}

type AsyncSearchSelectProps = (
  | { label: string; "aria-label"?: string }
  | { label?: never; "aria-label": string }
) & {
  placeholder: string;
  fetchFn: (query: string) => Promise<AsyncSearchSelectOption[]>;
  value: AsyncSearchSelectOption | null;
  onChange: (option: AsyncSearchSelectOption | null) => void;
  error?: React.ReactNode;
};

export default function AsyncSearchSelect({
  label,
  "aria-label": ariaLabel,
  placeholder,
  fetchFn,
  value,
  onChange,
  error,
}: AsyncSearchSelectProps) {
  const t = useTranslations();
  const [query, setQuery] = useState("");
  const [options, setOptions] = useState<AsyncSearchSelectOption[] | null>(
    null,
  );
  const combobox = useCombobox({
    opened: Boolean(query),
    onDropdownClose: () => {
      combobox.resetSelectedOption();
      setQuery("");
    },
  });

  useEffect(() => {
    if (!query) return;

    // Invalidate the previous request as soon as the query changes, including
    // the time the next search spends waiting for the user to finish typing.
    let cancelled = false;
    const timer = window.setTimeout(async () => {
      const results = await fetchFn(query);
      if (!cancelled) setOptions(results);
    }, 900);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [query, fetchFn]);

  const handleSearchChange = (text: string) => {
    combobox.resetSelectedOption();
    setOptions(null);
    const nextQuery = text.trim() ? text : "";
    setQuery(nextQuery);
    if (!nextQuery && value) onChange(null);
  };

  return (
    <Combobox
      store={combobox}
      onOptionSubmit={(id) => {
        const option = options?.find((item) => item.value === id);
        if (option) onChange(option);
        combobox.closeDropdown();
      }}
      floatingHeight="viewport"
    >
      <Combobox.Target withExpandedAttribute>
        <TextInput
          variant="filled"
          label={label}
          aria-label={ariaLabel}
          placeholder={placeholder}
          value={query || value?.label || ""}
          onChange={(event) => handleSearchChange(event.currentTarget.value)}
          onBlur={() => combobox.closeDropdown()}
          error={error}
          rightSection={
            value ? (
              <Combobox.ClearButton
                tabIndex={0}
                aria-hidden={false}
                aria-label={t("clearSelection")}
                onClear={() => {
                  handleSearchChange("");
                  combobox.focusTarget();
                }}
              />
            ) : undefined
          }
        />
      </Combobox.Target>

      <Combobox.Dropdown>
        <Combobox.Options
          aria-label={ariaLabel ?? label}
          aria-busy={options === null}
        >
          <ScrollArea.Autosize
            type="scroll"
            mah="var(--combobox-floating-options-max-height)"
          >
            {options === null ? (
              <Combobox.Empty>
                <Loader />
              </Combobox.Empty>
            ) : options.length === 0 ? (
              <Combobox.Empty>{t("nothingFound")}</Combobox.Empty>
            ) : (
              options.map((option) => (
                <Combobox.Option key={option.value} value={option.value}>
                  {option.label}
                </Combobox.Option>
              ))
            )}
          </ScrollArea.Autosize>
        </Combobox.Options>
      </Combobox.Dropdown>
    </Combobox>
  );
}
