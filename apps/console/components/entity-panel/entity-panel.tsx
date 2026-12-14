import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ComponentProps,
  type FormEvent,
  type ReactNode,
} from "react";
import {
  ActionIcon,
  Button,
  CloseButton,
  CopyButton,
  Drawer,
  Group,
  Stack,
  Tabs,
  Text,
  TextInput,
  Tooltip,
} from "@mantine/core";
import { GoCheck, GoCopy } from "react-icons/go";
import { useTranslations } from "@/i18n";
import classes from "./entity-panel.module.css";

export interface EntityPanelAction {
  disabled?: boolean;
  label: ReactNode;
  loading?: boolean;
  /** Resolve `false` when the action did not run, so callers stay open. */
  onClick: () => void | boolean | Promise<void | boolean>;
}

export interface EntityPanelConfirmation {
  confirmLabel?: ReactNode;
  message: ReactNode;
  /** Word the user must type before confirming. */
  word?: string;
}

export interface EntityPanelDestructiveAction extends EntityPanelAction {
  confirmation: EntityPanelConfirmation;
  /** The entity outlives the action: confirming returns to the form. */
  keepOpen?: boolean;
}

interface EntityPanelControls {
  pending: boolean;
  run: (action: EntityPanelAction) => Promise<boolean>;
}

export interface EntityPanelTab {
  /** Render a tab action through `run` to share the panel's pending state. */
  content: ReactNode | ((controls: EntityPanelControls) => ReactNode);
  /** Validation message shown beside the tab label. */
  error?: ReactNode;
  /** Lets the content fill the body edge to edge instead of scrolling. */
  flush?: boolean;
  label: ReactNode;
  value: string;
}

export interface EntityPanelSecret {
  label: ReactNode;
  value: string;
  warning?: ReactNode;
}

interface Props {
  children?: ReactNode;
  /** Closes the panel; callers keep the selection, so it stays visible while closing. */
  onClose: () => void;
  opened: boolean;
  /** Absent on a read-only panel, whose footer only closes it. */
  primary?: EntityPanelAction;
  /** A new entity can always be saved, an existing one only once `dirty`. */
  creating?: boolean;
  /** Marks the form as changed so closing asks for confirmation. */
  dirty?: boolean;
  destructive?: EntityPanelDestructiveAction;
  secondaryDestructive?: EntityPanelDestructiveAction;
  position?: ComponentProps<typeof Drawer.Root>["position"];
  /** Replaces the body and footer with a one-time secret. */
  secret?: EntityPanelSecret | null;
  size?: ComponentProps<typeof Drawer.Root>["size"];
  tabs?: EntityPanelTab[];
  title: ReactNode;
}

type View = "form" | "delete" | "discard";

const FIRST_FIELD_SELECTOR = [
  'input:not([type="hidden"]):not([disabled]):not([readonly])',
  "textarea:not([disabled]):not([readonly])",
  "select:not([disabled])",
  // A read-only code editor is still editable to the browser.
  '[contenteditable="true"]:not([aria-readonly="true"])',
].join(", ");

const EntityPanel: React.FC<Props> = ({
  children,
  creating = false,
  dirty = false,
  destructive,
  secondaryDestructive,
  onClose,
  opened,
  position = "right",
  primary,
  secret = null,
  size = "md",
  tabs,
  title,
}) => {
  const t = useTranslations();
  // The form, or the confirmation that replaces it. Nothing inside the form may
  // hold this ref: its body is rebuilt when tabs come or go.
  const bodyRef = useRef<HTMLElement | null>(null);
  const drawerRef = useRef<HTMLDivElement>(null);
  const [view, setView] = useState<View>("form");
  const [destructiveChoice, setDestructiveChoice] = useState<
    "primary" | "secondary"
  >("primary");
  const selectedDestructive =
    destructiveChoice === "primary" ? destructive : secondaryDestructive;
  const [word, setWord] = useState("");
  const [pending, setPending] = useState(false);
  const [activeTab, setActiveTab] = useState("");
  const setBody = useCallback((node: HTMLElement | null) => {
    bodyRef.current = node;
  }, []);
  // The tab on show: none without tabs, the first one until another is chosen.
  const currentTab = tabs?.some((tab) => tab.value === activeTab)
    ? activeTab
    : (tabs?.[0]?.value ?? "");

  useEffect(() => {
    if (opened) return;
    setView("form");
    setWord("");
    setDestructiveChoice("primary");
    setPending(false);
    setActiveTab("");
  }, [opened]);

  const run = useCallback(
    async (action: EntityPanelAction) => {
      if (pending || action.disabled || action.loading) return false;
      setPending(true);
      try {
        const result = await action.onClick();
        return result !== false;
      } catch {
        return false;
      } finally {
        setPending(false);
      }
    },
    [pending],
  );

  // An existing entity has nothing to save until it changes.
  const saveDisabled = primary?.disabled || (!creating && !dirty);
  const submit = useCallback(() => {
    if (primary && !saveDisabled) void run(primary);
  }, [primary, run, saveDisabled]);

  const requestClose = useCallback(() => {
    if (pending) return;
    if (view !== "form") {
      setView("form");
      setWord("");
      return;
    }
    if (dirty) {
      setWord("");
      setView("discard");
      return;
    }
    onClose();
  }, [dirty, onClose, pending, view]);

  const backToForm = useCallback(() => {
    setView("form");
    setWord("");
  }, []);

  const confirmDestructive = useCallback(async () => {
    if (!selectedDestructive) return;
    if (
      selectedDestructive.confirmation.word &&
      word !== selectedDestructive.confirmation.word
    )
      return;
    if (!(await run(selectedDestructive))) return;
    if (selectedDestructive.keepOpen) backToForm();
    else onClose();
  }, [backToForm, selectedDestructive, onClose, run, word]);

  const closeAfterDiscard = useCallback(() => {
    setView("form");
    setWord("");
    onClose();
  }, [onClose]);

  useEffect(() => {
    if (!opened || secret) return;
    const handle = window.setTimeout(() => {
      const field =
        bodyRef.current?.querySelector<HTMLElement>(FIRST_FIELD_SELECTOR);
      field?.focus();
    }, 60);
    return () => window.clearTimeout(handle);
  }, [currentTab, opened, secret, view]);

  // The panel owns Escape: its confirm views must not be closed by the drawer,
  // and a dirty form asks before it closes.
  useEffect(() => {
    if (!opened || secret) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      // A nested modal owns the keyboard: only the topmost dialog handles it.
      const dialogs = document.querySelectorAll('[role="dialog"]');
      if (dialogs[dialogs.length - 1] !== drawerRef.current) return;
      if (event.key === "Escape") {
        const target = event.target;
        if (
          target instanceof Element &&
          target.closest('[data-mantine-stop-propagation="true"]')
        )
          return;
        event.preventDefault();
        event.stopPropagation();
        if (pending) return;
        if (view === "form") requestClose();
        else backToForm();
        return;
      }
      if (
        view === "form" &&
        (event.metaKey || event.ctrlKey) &&
        event.key === "Enter"
      ) {
        event.preventDefault();
        submit();
      }
    };
    document.addEventListener("keydown", handleKeyDown, true);
    return () => document.removeEventListener("keydown", handleKeyDown, true);
  }, [backToForm, opened, pending, requestClose, secret, submit, view]);

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    submit();
  };

  let primaryLabel: ReactNode;
  let primaryOnClick: (() => void) | undefined;
  let primaryType: "button" | "submit" = "button";
  let primaryDisabled = pending;
  let primaryLoading = pending;
  if (secret) {
    primaryLabel = t("close");
    primaryOnClick = onClose;
  } else if (view === "form") {
    primaryLabel = primary?.label;
    primaryType = "submit";
    primaryDisabled = saveDisabled || pending;
    primaryLoading = pending || primary?.loading === true;
  } else if (view === "delete") {
    const confirmation = selectedDestructive?.confirmation;
    primaryLabel =
      confirmation?.confirmLabel ?? selectedDestructive?.label ?? t("confirm");
    primaryDisabled =
      pending ||
      selectedDestructive?.disabled === true ||
      (confirmation?.word !== undefined && word !== confirmation.word);
    primaryLoading = pending || selectedDestructive?.loading === true;
    primaryOnClick = () => void confirmDestructive();
  } else {
    primaryLabel = t("discardChanges");
    primaryOnClick = closeAfterDiscard;
  }

  const primaryButton = (
    <Button
      type={primaryType}
      disabled={primaryDisabled}
      loading={primaryLoading}
      onClick={primaryOnClick}
      color={view === "delete" ? "red" : undefined}
    >
      {primaryLabel}
    </Button>
  );

  return (
    <Drawer.Root
      size={size}
      opened={opened}
      onClose={requestClose}
      position={position}
      closeOnEscape={false}
      closeOnClickOutside={!secret && view === "form" && !pending}
    >
      <Drawer.Overlay />
      <Drawer.Content ref={drawerRef} p={0}>
        <div className={classes.panel}>
          <Group
            justify="space-between"
            wrap="nowrap"
            className={classes.header}
          >
            <Drawer.Title className={classes.title}>{title}</Drawer.Title>
            {!secret && view === "form" && (
              <CloseButton
                aria-label={t("close")}
                disabled={pending}
                onClick={requestClose}
              />
            )}
          </Group>

          {secret ? (
            <>
              <div className={classes.body}>
                <Stack>
                  <Text size="sm" c="dimmed">
                    {secret.warning ?? t("secretOneTimeWarning")}
                  </Text>
                  <Group align="flex-end" wrap="nowrap">
                    <TextInput
                      readOnly
                      variant="filled"
                      label={secret.label}
                      value={secret.value}
                      style={{ flex: 1 }}
                    />
                    <CopyButton value={secret.value} timeout={3000}>
                      {({ copied, copy }) => (
                        <Tooltip label={copied ? t("copied") : t("copy")}>
                          <ActionIcon
                            type="button"
                            color={copied ? "green" : "blue"}
                            aria-label={copied ? t("copied") : t("copy")}
                            onClick={copy}
                          >
                            {copied ? <GoCheck /> : <GoCopy />}
                          </ActionIcon>
                        </Tooltip>
                      )}
                    </CopyButton>
                  </Group>
                </Stack>
              </div>
              <div className={classes.footer}>
                <div />
                <div className={classes.footerActions}>{primaryButton}</div>
              </div>
            </>
          ) : view === "form" ? (
            <form
              ref={setBody}
              className={classes.form}
              onSubmit={handleSubmit}
            >
              {tabs ? (
                <Tabs
                  keepMounted={false}
                  value={currentTab}
                  onChange={(value) => setActiveTab(value ?? "")}
                  className={classes.tabs}
                >
                  <Tabs.List className={classes.tabsList}>
                    {tabs.map((tab) => (
                      <Tabs.Tab key={tab.value} value={tab.value}>
                        {tab.label}
                        {tab.error && (
                          <Text span className={classes.tabError}>
                            {" · "}
                            {tab.error}
                          </Text>
                        )}
                      </Tabs.Tab>
                    ))}
                  </Tabs.List>
                  {tabs.map((tab) => (
                    <Tabs.Panel
                      key={tab.value}
                      value={tab.value}
                      className={`${classes.tabBody}${tab.flush ? ` ${classes.tabBodyFlush}` : ""}`}
                    >
                      {typeof tab.content === "function"
                        ? tab.content({ pending, run })
                        : tab.content}
                    </Tabs.Panel>
                  ))}
                </Tabs>
              ) : (
                <div className={classes.body}>{children}</div>
              )}

              <div className={classes.footer}>
                <div className={classes.footerActions}>
                  {([destructive, secondaryDestructive] as const).map(
                    (action, index) =>
                      action && (
                        <Button
                          key={index}
                          type="button"
                          variant="light"
                          color="red"
                          disabled={pending || action.disabled}
                          loading={action.loading}
                          onClick={() => {
                            setDestructiveChoice(
                              index === 0 ? "primary" : "secondary",
                            );
                            setWord("");
                            setView("delete");
                          }}
                        >
                          {action.label}
                        </Button>
                      ),
                  )}
                </div>
                <div className={classes.footerActions}>
                  <Button
                    type="button"
                    variant="default"
                    disabled={pending}
                    onClick={requestClose}
                  >
                    {primary ? t("cancel") : t("close")}
                  </Button>
                  {primary && primaryButton}
                </div>
              </div>
            </form>
          ) : (
            <>
              <div ref={setBody} className={classes.body}>
                <Stack>
                  <Text size="sm">
                    {view === "delete"
                      ? selectedDestructive?.confirmation.message
                      : t("confirmDiscardChanges")}
                  </Text>
                  {view === "delete" &&
                    selectedDestructive?.confirmation.word && (
                      <TextInput
                        data-autofocus
                        variant="filled"
                        label={t("typeDeleteToConfirm")}
                        placeholder={selectedDestructive.confirmation.word}
                        value={word}
                        onChange={(event) => setWord(event.currentTarget.value)}
                      />
                    )}
                </Stack>
              </div>
              <div className={classes.footer}>
                <div />
                <div className={classes.footerActions}>
                  <Button
                    type="button"
                    variant="default"
                    disabled={pending}
                    onClick={backToForm}
                  >
                    {t("cancel")}
                  </Button>
                  {primaryButton}
                </div>
              </div>
            </>
          )}
        </div>
      </Drawer.Content>
    </Drawer.Root>
  );
};

export default EntityPanel;
