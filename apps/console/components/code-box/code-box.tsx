import React from "react";
import { useComputedColorScheme } from "@mantine/core";
import CodeMirror from "@uiw/react-codemirror";
import { json } from "@codemirror/lang-json";
import { yaml } from "@codemirror/lang-yaml";
import { ace } from "./ace";
import { codeThemes } from "./code-theme";

const languages = { json: [json()], yaml: [yaml()], ace: [ace] };

interface Props {
  value: string;
  readOnly?: boolean;
  onChange: (value: string) => void;
  language?: keyof typeof languages;
}

const CodeBox: React.FC<Props> = ({
  value,
  readOnly = false,
  onChange,
  language = "json",
}) => {
  const colorScheme = useComputedColorScheme("light");
  return (
    <CodeMirror
      readOnly={readOnly}
      editable={!readOnly}
      indentWithTab
      height="100%"
      style={{ height: "100%", width: "100%", minHeight: 0 }}
      value={value}
      theme={codeThemes[colorScheme]}
      onError={console.log}
      extensions={languages[language]}
      onChange={onChange}
    />
  );
};

export default CodeBox;
