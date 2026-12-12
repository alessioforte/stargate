import { Anchor, Button, Stack, Text, Title } from "@mantine/core";
import { Link } from "react-router";
import { useTranslations } from "@/i18n";
import { hrefWithReturnTo } from "@/lib/auth-flow";
import useStore from "@/store";
import type { LinkError } from "@/store/types";

const messages = {
  expired_invitation: [
    "invitationExpiredTitle",
    "invitationExpiredDescription",
  ],
  invalid_signup: ["signupLinkInvalidTitle", "signupLinkInvalidDescription"],
  invalid_reset: ["resetLinkInvalidTitle", "resetLinkInvalidDescription"],
  unavailable: [
    "linkVerificationFailedTitle",
    "linkVerificationFailedDescription",
  ],
} as const;

export default function LinkErrorState({
  error,
  returnTo,
  allowSignup = false,
}: {
  error: LinkError;
  returnTo: string | null;
  allowSignup?: boolean;
}) {
  const t = useTranslations();
  const clearAuthError = useStore((state) => state.clearAuthError);
  const [title, description] = messages[error];
  const requestPath =
    error === "invalid_reset"
      ? "/reset-password"
      : error === "invalid_signup" && allowSignup
        ? "/signup"
        : null;

  return (
    <Stack gap="lg">
      <Title order={1} size="h2" ta="center">
        {t(title)}
      </Title>
      <Text size="sm">{t(description)}</Text>
      {requestPath && (
        <Button
          component={Link}
          to={hrefWithReturnTo(requestPath, returnTo)}
          onClick={clearAuthError}
        >
          {t("requestNewLink")}
        </Button>
      )}
      <Anchor
        component={Link}
        to={hrefWithReturnTo("/login", returnTo)}
        onClick={clearAuthError}
        ta="center"
        size="sm"
      >
        {t("backToLogin")}
      </Anchor>
    </Stack>
  );
}
