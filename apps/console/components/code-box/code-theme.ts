import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { tags } from "@lezer/highlight";
import { EditorView, type Extension } from "@uiw/react-codemirror";

const tint = (color: string, percent: number) =>
  `color-mix(in srgb, ${color} ${percent}%, transparent)`;

const text = "var(--mantine-color-text)";
const accent = "var(--mantine-primary-color-filled)";
const match = "var(--app-brand-mark)";
const border = "1px solid var(--app-border)";

// The console variables follow the color scheme, so one set of rules serves both.
const surfaces = {
  "&": { color: text, backgroundColor: "var(--app-surface)" },
  ".cm-content": { caretColor: text },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: text },
  "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection":
    { backgroundColor: tint(accent, 24) },
  ".cm-gutters": {
    color: "var(--app-text-muted)",
    backgroundColor: "var(--app-surface-muted)",
    borderRight: border,
  },
  // Translucent: the selection is drawn on a layer below the lines.
  ".cm-activeLine": { backgroundColor: tint("var(--app-text-muted)", 8) },
  ".cm-activeLineGutter": { color: text, backgroundColor: "var(--app-hover)" },
  ".cm-selectionMatch": { backgroundColor: tint(accent, 14) },
  "&.cm-focused .cm-matchingBracket": { backgroundColor: tint(accent, 22) },
  ".cm-foldPlaceholder": {
    color: "var(--app-text-muted)",
    backgroundColor: "var(--app-hover)",
    border,
  },
  ".cm-panels": { color: text, backgroundColor: "var(--app-surface-muted)" },
  ".cm-panels-top": { borderBottom: border },
  ".cm-panels-bottom": { borderTop: border },
  ".cm-textfield, .cm-button": {
    backgroundColor: "var(--app-surface)",
    backgroundImage: "none",
    border,
  },
  ".cm-searchMatch": { backgroundColor: tint(match, 30) },
  ".cm-searchMatch-selected": { backgroundColor: tint(match, 55) },
};

const syntax = HighlightStyle.define([
  { tag: tags.comment, color: "var(--app-code-comment)" },
  { tag: tags.propertyName, color: "var(--app-code-property)" },
  { tag: tags.string, color: "var(--app-code-string)" },
  { tag: tags.number, color: "var(--app-code-number)" },
  {
    tag: [tags.bool, tags.null, tags.keyword, tags.operator],
    color: "var(--app-code-keyword)",
  },
  { tag: tags.punctuation, color: "var(--app-text-muted)" },
]);

const build = (dark: boolean): Extension => [
  EditorView.theme(surfaces, { dark }),
  syntaxHighlighting(syntax),
];

/** `dark` only picks CodeMirror's own defaults for what is not styled here. */
export const codeThemes = { light: build(false), dark: build(true) };
