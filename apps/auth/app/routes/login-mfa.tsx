import { useEffect, useState } from "react";
import { Link, useSearchParams } from "react-router";
import {
  Alert,
  Anchor,
  Button,
  Flex,
  PinInput,
  Stack,
  Text,
  Title,
} from "@mantine/core";
import { useLocalizedForm } from "@/i18n/form";
import { getReturnTo, hrefWithReturnTo, storeReturnTo } from "@/lib/auth-flow";
import { useTranslations } from "@/i18n";
import useStore from "@/store";
import { useRouterLike } from "../../lib/navigation";

export default function LoginMFAPage() {
  const t = useTranslations();
  const router = useRouterLike();
  const [searchParams, setSearchParams] = useSearchParams();
  const loading = useStore((state) => state.loading);
  const message = useStore((state) => state.message);
  const challenge = useStore((state) => state.pendingMfa);
  const resumeLoginMfa = useStore((state) => state.resumeLoginMfa);
  const verifyMFAChallenge = useStore((state) => state.verifyMFAChallenge);
  const returnTo = getReturnTo(searchParams);
  const [localError, setLocalError] = useState<string | null>(null);

  useEffect(() => {
    storeReturnTo(searchParams.get("return_to"));
    const challengeId = searchParams.get("challenge_id");
    resumeLoginMfa(challengeId);
    if (challengeId !== null) {
      const params = new URLSearchParams(searchParams);
      params.delete("challenge_id");
      setSearchParams(params, { replace: true });
    }
  }, [resumeLoginMfa, searchParams, setSearchParams]);

  const form = useLocalizedForm({
    initialValues: {
      code: "",
    },
    validate: {
      code: (value) => (value.trim().length < 4 ? "errors.code" : null),
    },
  });

  const handleSubmit = async (values: { code: string }) => {
    if (!challenge) {
      setLocalError("errors.missingChallenge");
      return;
    }

    setLocalError(null);
    const result = await verifyMFAChallenge(
      challenge.challengeId,
      values.code.trim(),
    );

    if (result.status === "authenticated") {
      router.replace(hrefWithReturnTo("/select-organization", returnTo));
    }
  };

  return (
    <Stack gap="lg">
      <Flex direction="column" align="center">
        <Title order={1} size="h2">
          {t("verificationCode")}
        </Title>
        <Text mt="md" c="dimmed" size="sm" ta="center">
          {challenge ? t("loginMfaCodeSent") : t("errors.missingChallenge")}
        </Text>
      </Flex>
      <form onSubmit={form.onSubmit(handleSubmit)}>
        <Stack gap="md">
          {(message || localError) && (
            <Alert
              color={message?.type === "error" || localError ? "red" : "yellow"}
              title={
                message?.type === "error" || localError ? t("error") : undefined
              }
            >
              {localError ? t(localError) : message && t(message.text)}
            </Alert>
          )}
          <Flex my="md" justify="center">
            <PinInput
              length={6}
              oneTimeCode
              type="number"
              ariaLabel={t("verificationCode")}
              {...form.getInputProps("code")}
            />
          </Flex>
          <Button fullWidth type="submit" loading={loading}>
            {t("verify")}
          </Button>
          <Anchor
            mt="md"
            component={Link}
            to={hrefWithReturnTo("/login", returnTo)}
            ta="center"
            size="sm"
          >
            {t("backToLogin")}
          </Anchor>
        </Stack>
      </form>
    </Stack>
  );
}
