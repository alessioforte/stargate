import { useEffect, useRef, useState } from "react";
import { Link, useSearchParams } from "react-router";
import {
  Alert,
  Anchor,
  Box,
  Button,
  Center,
  Loader,
  PasswordInput,
  Stack,
  Text,
  TextInput,
  Title,
} from "@mantine/core";
import { useForm } from "@mantine/form";
import { getReturnTo, hrefWithReturnTo, storeReturnTo } from "@/lib/auth-flow";
import { useTranslations } from "@/i18n";
import type { FlowContinuation } from "@/services/types";
import type { LinkError } from "@/store/types";
import { LuLockKeyhole } from "react-icons/lu";
import LinkErrorState from "./link-error-state";
import useStore from "@/store";
import SignupRequest from "./signup-request";

interface SignupValues {
  email: string;
  givenName: string;
  familyName: string;
  nickname: string;
  phoneNumber: string;
  password: string;
  confirmPassword: string;
}

const emptyValues: SignupValues = {
  email: "",
  givenName: "",
  familyName: "",
  nickname: "",
  phoneNumber: "",
  password: "",
  confirmPassword: "",
};

/**
 * `/signup` without a token starts a self-registration (when the server
 * allows one); with the emailed token it completes the account.
 */
export default function SignupPage() {
  const [searchParams] = useSearchParams();
  const token = searchParams.get("token");
  return token ? <SignupCompletion key={token} /> : <SignupRequest />;
}

function SignupCompletion() {
  const t = useTranslations();
  const [searchParams] = useSearchParams();

  const loadSignup = useStore((state) => state.loadSignup);
  const completeSignup = useStore((state) => state.completeSignup);
  const clearAuthError = useStore((state) => state.clearAuthError);
  const features = useStore((state) => state.features);
  const loading = useStore((state) => state.loading);
  const message = useStore((state) => state.message);

  const returnToParam = searchParams.get("return_to");
  const returnTo = getReturnTo(searchParams);
  const sourceToken = searchParams.get("token") ?? "";

  const [completionToken, setCompletionToken] = useState("");
  const [linkError, setLinkError] = useState<LinkError | null>(null);
  const [completed, setCompleted] = useState(false);
  const [continuation, setContinuation] = useState<FlowContinuation | null>(
    null,
  );

  const form = useForm<SignupValues>({
    initialValues: emptyValues,
    validate: {
      email: (value) => (!value.includes("@") ? t("errors.email") : null),
      password: (value) =>
        value.length > 5 ? null : t("errors.passwordTooShort"),
      confirmPassword: (value, values) =>
        value === values.password ? null : t("errors.passwordMismatch"),
    },
  });
  const formRef = useRef(form);
  formRef.current = form;

  useEffect(() => {
    storeReturnTo(returnToParam);
  }, [returnToParam]);

  useEffect(() => {
    let cancelled = false;

    void loadSignup(sourceToken).then((result) => {
      if (cancelled) return;

      if (result.status === "error") {
        setLinkError(result.reason);
        return;
      }

      const { signup } = result;
      setCompletionToken(signup.token);
      formRef.current.setValues({
        email: signup.email,
        givenName: signup.givenName ?? "",
        familyName: signup.familyName ?? "",
        nickname: signup.nickname ?? "",
        phoneNumber: signup.phoneNumber ?? "",
        password: "",
        confirmPassword: "",
      });
    });

    return () => {
      cancelled = true;
    };
  }, [sourceToken, loadSignup]);

  const handleSubmit = async (values: SignupValues) => {
    if (!completionToken || !sourceToken) {
      setLinkError("invalid_signup");
      return;
    }

    const payload = {
      token: completionToken,
      givenName: values.givenName.trim(),
      familyName: values.familyName.trim(),
      nickname: values.nickname.trim(),
      password: values.password,
      phoneNumber: values.phoneNumber.trim() || null,
    };
    let result = await completeSignup(payload);

    if (result.status === "error" && result.linkError === "invalid_signup") {
      // The completion JWT can expire while the emailed invitation still works.
      const refreshed = await loadSignup(sourceToken);
      if (refreshed.status === "error") {
        setLinkError(refreshed.reason);
        return;
      }

      setCompletionToken(refreshed.signup.token);
      result = await completeSignup({
        ...payload,
        token: refreshed.signup.token,
      });
    }

    if (result.status === "success") {
      setContinuation(result.continuation ?? null);
      setCompleted(true);
    } else if (result.linkError) {
      setLinkError(result.linkError);
    }
  };

  if (completed) {
    return (
      <Stack gap="lg">
        <Box>
          <Center mb="lg">
            <Title order={1} size="h2">
              {t("accountCreatedMessage")}
            </Title>
          </Center>
          <Text c="dimmed" size="sm">
            {message?.text ?? t("signupCompletedDescription")}
          </Text>
        </Box>
        {continuation ? (
          <Button component="a" href={continuation.continueUrl} fullWidth>
            {t("continueToApp", { app: continuation.clientName })}
          </Button>
        ) : (
          <Button
            component={Link}
            to={hrefWithReturnTo("/login", returnTo)}
            onClick={clearAuthError}
            fullWidth
          >
            {t("goToLogin")}
          </Button>
        )}
      </Stack>
    );
  }

  if (linkError) {
    return (
      <LinkErrorState
        error={linkError}
        returnTo={returnTo}
        allowSignup={features?.signupMode === "open"}
      />
    );
  }

  if (!completionToken) {
    return (
      <Center p="xl" role="status">
        <Stack align="center">
          <Loader aria-hidden="true" />
          <Text size="sm">{t("checkingLink")}</Text>
        </Stack>
      </Center>
    );
  }

  return (
    <Stack my={60} gap="lg">
      <Box>
        <Center mb="lg">
          <Title order={1} size="h2">
            {t("signupTitle")}
          </Title>
        </Center>
        <Text c="dimmed" size="sm">
          {t("signupDescription")}
        </Text>
      </Box>
      <form onSubmit={form.onSubmit(handleSubmit)}>
        <Stack gap={0}>
          {message && (
            <Alert
              mb="lg"
              color={message.type === "error" ? "red" : "green"}
              title={message.type === "error" ? t("error") : undefined}
            >
              {message.text}
            </Alert>
          )}
          <TextInput
            mb="lg"
            type="email"
            variant="default"
            label={t("email")}
            description={t("signupEmailLockedDescription")}
            leftSection={<LuLockKeyhole aria-hidden="true" />}
            autoComplete="email"
            readOnly
            aria-readonly="true"
            styles={{
              input: { fontWeight: 600 },
              description: { color: "var(--mantine-color-text)" },
              section: { color: "var(--mantine-color-text)" },
            }}
            {...form.getInputProps("email")}
          />
          <TextInput
            style={{ minHeight: 90 }}
            variant="filled"
            label={t("firstName")}
            placeholder={t("firstName")}
            autoComplete="given-name"
            {...form.getInputProps("givenName")}
          />
          <TextInput
            style={{ minHeight: 90 }}
            variant="filled"
            label={t("lastName")}
            placeholder={t("lastName")}
            autoComplete="family-name"
            {...form.getInputProps("familyName")}
          />
          <TextInput
            style={{ minHeight: 90 }}
            variant="filled"
            label={t("username")}
            placeholder={t("username")}
            autoComplete="username"
            {...form.getInputProps("nickname")}
          />
          <TextInput
            style={{ minHeight: 90 }}
            variant="filled"
            label={t("phoneNumber")}
            placeholder={t("phoneNumber")}
            autoComplete="tel"
            {...form.getInputProps("phoneNumber")}
          />
          <PasswordInput
            withAsterisk
            style={{ minHeight: 90 }}
            variant="filled"
            label={t("newPassword")}
            placeholder={t("newPassword")}
            autoComplete="new-password"
            {...form.getInputProps("password")}
          />
          <PasswordInput
            withAsterisk
            style={{ minHeight: 90 }}
            variant="filled"
            label={t("confirmPassword")}
            placeholder={t("confirmPassword")}
            autoComplete="new-password"
            {...form.getInputProps("confirmPassword")}
          />
          <Button mt="md" fullWidth type="submit" loading={loading}>
            {t("createAccount")}
          </Button>
          <Anchor
            mt="lg"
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
