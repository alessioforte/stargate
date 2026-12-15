import { useEffect, useState } from "react";
import { useNavigate } from "react-router";
import { Alert, Button, Center, Stack } from "@mantine/core";
import { translate } from "@/i18n";
import useStore from "@/store";

export default function ErrorPage() {
  const navigate = useNavigate();
  const language = useStore((state) => state.language);
  const message =
    useStore((state) => state.adminError) ??
    translate(language, "unableToOpenConsole");
  const temporary = useStore((state) => state.adminErrorTemporary);
  const returnPath = useStore((state) => state.adminReturnPath);
  const sessionStatus = useStore((state) => state.adminSessionStatus);
  const retryAdminSession = useStore((state) => state.retryAdminSession);
  const signIn = useStore((state) => state.signIn);
  const [retrying, setRetrying] = useState(false);

  useEffect(() => {
    if (sessionStatus === "checking") {
      navigate("/", { replace: true });
    } else if (sessionStatus === "ready") {
      navigate(returnPath, { replace: true });
    }
  }, [navigate, returnPath, sessionStatus]);

  async function retry() {
    if (retrying) return;
    setRetrying(true);
    try {
      await retryAdminSession();
    } finally {
      setRetrying(false);
    }
  }

  if (sessionStatus === "checking") {
    return null;
  }

  return (
    <Center mih="100vh" p="md">
      <Stack w={400} maw="100%">
        <Alert
          color={temporary ? "yellow" : "red"}
          title={translate(
            language,
            temporary ? "serviceUnavailable" : "authenticationError",
          )}
        >
          {message}
        </Alert>
        {temporary ? (
          <Button loading={retrying} onClick={() => void retry()}>
            {translate(language, "retry")}
          </Button>
        ) : (
          <Button onClick={() => void signIn(returnPath)}>
            {translate(language, "signIn")}
          </Button>
        )}
      </Stack>
    </Center>
  );
}
