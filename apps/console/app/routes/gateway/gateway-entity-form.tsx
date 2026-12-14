import { useCallback, useEffect, useRef, type ReactNode } from "react";
import { Alert, Stack } from "@mantine/core";
import { EntityPanel } from "@/components";
import { useTranslations } from "@/i18n";
import type { GatewayNamedFormProps } from "./gateway-form-utils";

interface Editor {
  content: ReactNode;
  /** Validation error that belongs to the editor rather than to the fields. */
  errorKey: string;
  label: ReactNode;
}

interface Props {
  children: ReactNode;
  /** Gets a tab of its own, where it fills the panel. */
  editor?: Editor;
  form: {
    apply: () => boolean;
    dirty: boolean;
    error: { key: string } | null;
    initialName: string;
  };
  panel: GatewayNamedFormProps;
}

const GatewayEntityForm: React.FC<Props> = ({
  children,
  editor,
  form: { apply, dirty, error, initialName },
  panel: { creating, opened, sectionLabel, selectedName, onClose, onDelete },
}) => {
  const t = useTranslations();
  const alertRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    alertRef.current?.scrollIntoView({ block: "nearest" });
  }, [error]);

  // The panel rebuilds its body when the editor tab comes or goes: give the
  // keyboard focus back to the control that did it, which keeps a fixed id.
  // Switching tabs remounts the fields too, and must leave the focus alone.
  const tabbed = Boolean(editor);
  const focused = useRef({ id: "", tabbed });
  const restoreFocus = useCallback(
    (node: HTMLDivElement | null) => {
      if (focused.current.tabbed === tabbed) return;
      node?.querySelector<HTMLElement>(`[id="${focused.current.id}"]`)?.focus();
    },
    [tabbed],
  );

  const editorError =
    error && error.key === editor?.errorKey ? t(error.key) : null;
  const fieldsError = error && !editorError ? t(error.key) : null;
  const fields = (
    <Stack
      gap="md"
      ref={restoreFocus}
      onFocus={(event) => (focused.current = { id: event.target.id, tabbed })}
    >
      {fieldsError && (
        <Alert ref={alertRef} color="red">
          {fieldsError}
        </Alert>
      )}
      {children}
    </Stack>
  );

  return (
    <EntityPanel
      opened={opened}
      size="lg"
      title={
        creating
          ? `${t("newObject")}: ${sectionLabel}`
          : `${sectionLabel}: ${initialName}`
      }
      onClose={onClose}
      dirty={dirty}
      tabs={
        editor && [
          {
            value: "details",
            label: t("details"),
            error: fieldsError,
            content: fields,
          },
          {
            value: "editor",
            label: editor.label,
            error: editorError,
            flush: true,
            content: editor.content,
          },
        ]
      }
      // An untouched object has nothing to apply; a new one always does.
      primary={{
        label: t("applyToDraft"),
        disabled: !creating && !dirty,
        onClick: apply,
      }}
      destructive={
        creating
          ? undefined
          : {
              label: t("deleteObject"),
              onClick: () => onDelete(selectedName),
              confirmation: {
                message: t("confirmDeleteObject"),
                confirmLabel: t("deleteObject"),
              },
            }
      }
    >
      {fields}
    </EntityPanel>
  );
};

export default GatewayEntityForm;
