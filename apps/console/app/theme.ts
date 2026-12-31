import {
  ActionIcon,
  Alert,
  Autocomplete,
  Badge,
  Button,
  Card,
  Checkbox,
  Code,
  createTheme,
  Drawer,
  Input,
  Menu,
  Modal,
  MultiSelect,
  NumberInput,
  Pagination,
  PasswordInput,
  Pill,
  PillsInput,
  SegmentedControl,
  Select,
  Skeleton,
  Switch,
  Table,
  Tabs,
  TagsInput,
  Textarea,
  TextInput,
  Tooltip,
  type MantineColorsTuple,
} from "@mantine/core";

const brand: MantineColorsTuple = [
  "#eef4ff",
  "#d9e6fc",
  "#b0caf4",
  "#84abec",
  "#5f91e5",
  "#4480e1",
  "#2a6bd9",
  "#0f55c4",
  "#0a47a8",
  "#063a8c",
];

// Neutral, slightly cool surfaces for the dark scheme.
const dark: MantineColorsTuple = [
  "#d5d9df",
  "#a8aeb8",
  "#868d98",
  "#5a616c",
  "#363b44",
  "#2a2e35",
  "#1e2126",
  "#17191d",
  "#111316",
  "#0b0c0e",
];

const sans =
  '"Inter Variable", Inter, ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif';
const mono =
  '"JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';

export const theme = createTheme({
  primaryColor: "brand",
  primaryShade: { light: 7, dark: 6 },
  colors: { brand, dark },
  fontFamily: sans,
  fontFamilyMonospace: mono,
  fontSizes: { xs: "13px", sm: "14px", md: "14px", lg: "16px", xl: "18px" },
  spacing: { xs: "6px", sm: "8px", md: "12px", lg: "16px", xl: "20px" },
  defaultRadius: "md",
  radius: { xs: "3px", sm: "4px", md: "6px", lg: "10px", xl: "16px" },
  cursorType: "pointer",
  headings: {
    fontFamily: sans,
    fontWeight: "600",
    sizes: {
      h1: { fontSize: "24px", lineHeight: "1.25" },
      h2: { fontSize: "22px", lineHeight: "1.3" },
      h3: { fontSize: "18px", lineHeight: "1.35" },
      h4: { fontSize: "16px", lineHeight: "1.4" },
      h5: { fontSize: "15px", lineHeight: "1.45" },
      h6: { fontSize: "14px", lineHeight: "1.45" },
    },
  },
  components: {
    ActionIcon: ActionIcon.extend({
      defaultProps: { variant: "subtle", size: "var(--app-control-height)" },
    }),
    Alert: Alert.extend({
      defaultProps: { variant: "light" },
    }),
    Badge: Badge.extend({
      defaultProps: { radius: "sm", variant: "light", size: "sm" },
      vars: (_, { size }) => ({
        root: {
          "--badge-fz":
            size === "sm" ? "var(--app-font-size-caption)" : undefined,
        },
      }),
      styles: {
        label: { textTransform: "none", fontWeight: 500, letterSpacing: 0 },
      },
    }),
    Button: Button.extend({
      defaultProps: { size: "xs" },
      vars: (_, { size }) => ({
        root: {
          "--button-height":
            size === "xs" ? "var(--app-control-height)" : undefined,
          "--button-fz":
            size === "xs" ? "var(--mantine-font-size-md)" : undefined,
        },
      }),
      styles: { label: { fontWeight: 500 } },
    }),
    Input: Input.extend({
      defaultProps: { size: "xs" },
      vars: (_, { size }) => ({
        wrapper: {
          "--input-height":
            size === "xs" ? "var(--app-control-height)" : undefined,
          "--input-fz":
            size === "xs" ? "var(--mantine-font-size-md)" : undefined,
        },
      }),
    }),
    TextInput: TextInput.extend({ defaultProps: { size: "xs" } }),
    Select: Select.extend({ defaultProps: { size: "xs" } }),
    Autocomplete: Autocomplete.extend({ defaultProps: { size: "xs" } }),
    PasswordInput: PasswordInput.extend({ defaultProps: { size: "xs" } }),
    Textarea: Textarea.extend({ defaultProps: { size: "xs" } }),
    NumberInput: NumberInput.extend({ defaultProps: { size: "xs" } }),
    MultiSelect: MultiSelect.extend({
      defaultProps: { size: "xs" },
      // Leave room for the typing line at 14px without growing a single row.
      styles: (_, { size }) => ({
        input: {
          paddingBlock:
            size === "xs" ? "calc(var(--mantine-spacing-xs) / 2)" : undefined,
        },
      }),
    }),
    TagsInput: TagsInput.extend({
      defaultProps: { size: "xs" },
      // Leave room for the typing line at 14px without growing a single row.
      styles: (_, { size }) => ({
        input: {
          paddingBlock:
            size === "xs" ? "calc(var(--mantine-spacing-xs) / 2)" : undefined,
        },
      }),
    }),
    Pill: Pill.extend({
      vars: (_, __, { size }) => ({
        root: {
          "--pill-fz":
            size === "xs" ? "var(--app-font-size-caption)" : undefined,
        },
      }),
    }),
    // The typing area takes the rest of the row. Mantine reserves 100px for it,
    // which wraps a row whose pills would still fit.
    PillsInputField: PillsInput.Field.extend({
      styles: { field: { minWidth: "40px" } },
    }),
    SegmentedControl: SegmentedControl.extend({
      defaultProps: { size: "xs" },
      vars: () => ({
        root: { "--sc-font-size": "var(--mantine-font-size-md)" },
      }),
      styles: {
        root: { padding: "2px" },
        label: {
          minHeight: "calc(var(--app-control-height) - 4px)",
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          padding: "0 var(--mantine-spacing-sm)",
        },
      },
    }),
    Switch: Switch.extend({
      defaultProps: { size: "xs" },
      styles: { label: { fontSize: "var(--mantine-font-size-md)" } },
    }),
    Checkbox: Checkbox.extend({
      defaultProps: { size: "xs" },
      styles: { label: { fontSize: "var(--mantine-font-size-md)" } },
    }),
    Table: Table.extend({
      defaultProps: {
        verticalSpacing: "var(--app-table-row-padding)",
        horizontalSpacing: "sm",
      },
    }),
    Pagination: Pagination.extend({
      defaultProps: { size: "sm" },
      vars: () => ({
        root: {
          "--pagination-control-size": "var(--app-control-height)",
          "--pagination-control-fz": "var(--mantine-font-size-md)",
        },
      }),
    }),
    Card: Card.extend({
      defaultProps: { radius: "lg", withBorder: true },
    }),
    Code: Code.extend({
      styles: { root: { fontSize: "13px" } },
    }),
    Drawer: Drawer.extend({
      defaultProps: {
        overlayProps: { backgroundOpacity: 0.35, blur: 2 },
      },
    }),
    Menu: Menu.extend({
      defaultProps: { shadow: "md", radius: "md" },
      styles: {
        item: {
          minHeight: "var(--app-control-height)",
          padding:
            "calc(var(--mantine-spacing-xs) / 2) var(--mantine-spacing-sm)",
        },
      },
    }),
    Modal: Modal.extend({
      defaultProps: {
        centered: true,
        radius: "lg",
        overlayProps: { backgroundOpacity: 0.35, blur: 2 },
      },
    }),
    Skeleton: Skeleton.extend({
      defaultProps: { radius: "sm" },
    }),
    Tabs: Tabs.extend({
      styles: {
        tab: {
          fontWeight: 500,
          minHeight: "var(--app-control-height)",
          padding: "var(--mantine-spacing-xs) var(--mantine-spacing-sm)",
        },
      },
    }),
    Tooltip: Tooltip.extend({
      defaultProps: { withArrow: true, openDelay: 250 },
    }),
  },
});
