import { useEffect } from "react";
import { Link, useSearchParams } from "react-router";
import {
  Alert,
  Anchor,
  Box,
  Button,
  Center,
  Stack,
  Text,
  TextInput,
  Title,
} from "@mantine/core";
import { useLocalizedForm } from "@/i18n/form";
import {
  getInteractionId,
  getReturnTo,
  hrefWithReturnTo,
  storeReturnTo,
} from "@/lib/auth-flow";
import { useTranslations } from "@/i18n";
import useStore from "@/store";

export default function ResetPasswordPage() {
  const t = useTranslations();
  const [searchParams] = useSearchParams();
  const forgotPassword = useStore((state) => state.forgotPassword);
  const loading = useStore((state) => state.loading);
  const message = useStore((state) => state.message);
  const returnToParam = searchParams.get("return_to");
  const returnTo = getReturnTo(searchParams);
  const interactionId = getInteractionId(returnTo);

  useEffect(() => {
    storeReturnTo(returnToParam);
  }, [returnToParam]);

  const form = useLocalizedForm({
    initialValues: {
      email: "",
    },
    validate: {
      email: (value) => (!value.includes("@") ? "errors.email" : null),
    },
  });

  const handleSubmit = async (values: { email: string }) => {
    await forgotPassword(values.email.trim(), interactionId);
  };

  return (
    <Stack gap="lg">
      <Box>
        <Center mb="lg">
          <Title order={1} size="h2">
            {t("forgotPasswordTitle")}
          </Title>
        </Center>
        <Text c="dimmed" size="sm">
          {t("recoverPasswordDescription")}
        </Text>
      </Box>
      <form onSubmit={form.onSubmit(handleSubmit)}>
        <Stack gap="md">
          {message && (
            <Alert
              color={message.type === "error" ? "red" : "green"}
              title={message.type === "error" ? t("error") : undefined}
            >
              {t(message.text)}
            </Alert>
          )}
          <TextInput
            withAsterisk
            type="email"
            variant="filled"
            label={t("email")}
            placeholder={t("email")}
            autoComplete="email"
            {...form.getInputProps("email")}
          />
          <Button fullWidth type="submit" loading={loading}>
            {t("resetPassword")}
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
