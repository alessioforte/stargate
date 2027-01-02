import { useForm, type UseFormInput } from "@mantine/form";
import { useTranslations } from ".";

/** Validation stores catalog keys, so an existing error follows the language. */
export function useLocalizedForm<Values extends object>(
  input: UseFormInput<Values>,
) {
  const form = useForm(input);
  const t = useTranslations();
  const getInputProps: typeof form.getInputProps = (...args) => {
    const props = form.getInputProps(...args);
    return {
      ...props,
      error: typeof props.error === "string" ? t(props.error) : props.error,
    };
  };
  return { ...form, getInputProps };
}
