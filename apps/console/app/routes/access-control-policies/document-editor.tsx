import { Alert, Stack, Text } from "@mantine/core";
import { CodeBox } from "@/components";
import { useTranslations } from "@/i18n";
import type { PolicyDiagnostic } from "@/services/types";
import classes from "./access-control-policies.module.css";

interface Props {
  content: string;
  diagnostics: PolicyDiagnostic[];
  onChange: (value: string) => void;
}

const DocumentEditor: React.FC<Props> = ({
  content,
  diagnostics,
  onChange,
}) => {
  const t = useTranslations();

  return (
    <>
      <div className={classes.editor}>
        <CodeBox language="yaml" value={content} onChange={onChange} />
      </div>

      {/* Below the editor, so the text does not move when they appear. */}
      {diagnostics.length > 0 && (
        <Alert color="red" radius={0} className={classes.diagnostics}>
          <Stack gap={4}>
            {diagnostics.slice(0, 5).map((diagnostic) => (
              <Text key={`${diagnostic.line}-${diagnostic.message}`}>
                {t("line")} {diagnostic.line}: {diagnostic.message}
              </Text>
            ))}
          </Stack>
        </Alert>
      )}
    </>
  );
};

export default DocumentEditor;
