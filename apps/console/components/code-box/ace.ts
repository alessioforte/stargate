import { StreamLanguage } from "@codemirror/language";

// ACE documents have one statement or metadata comment per line. Keep even
// an unfinished string local to its rule while the document is being edited.
export const ace = StreamLanguage.define({
  name: "ace",
  languageData: { commentTokens: { line: "#" } },
  token(stream) {
    if (stream.eatSpace()) return null;
    if (stream.match(/^#.*/)) return "lineComment";
    if (stream.match(/^(?:"[^"]*"?|'[^']*'?)/)) return "string";
    if (stream.match(/^(?:[<>]=?|[!=]=)/)) return "operator";
    if (stream.eat(/[();]/)) return "punctuation";

    // Keep dotted attributes, resource actions and ISO date/time values whole.
    if (stream.eatWhile(/[^\s();<>=!]/)) {
      const word = stream.current();
      if (/^(ALLOW|DENY|FOR|WHEN|NOT|AND|OR|CONTAINS)$/i.test(word))
        return "keyword";
      if (word === "true" || word === "false") return "bool";
      if (/^[+-]?\.?\d/.test(word)) return "number";
      return "propertyName";
    }
    stream.next();
    return null;
  },
});
