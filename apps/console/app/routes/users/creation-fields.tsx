import { Autocomplete, PasswordInput, Select, TextInput } from "@mantine/core";
import type { UseFormReturnType } from "@mantine/form";
import { useTranslations } from "@/i18n";
import { organizationOptions } from "@/lib/organization-options";
import type { Organization } from "@/services/types";
import {
  MEMBERSHIP_ROLE_SUGGESTIONS,
  membershipRoleFilter,
} from "./membership-role";
import type { CreationMode, DetailsValues } from "./user-form";

export interface App {
  id: string;
  name: string;
}

interface Props {
  /** Enabled OAuth clients that register an `initiate_login_uri`. */
  apps: App[];
  form: UseFormReturnType<DetailsValues>;
  mode: CreationMode;
  organizations: Organization[];
}

/** The fields a new user has and an existing one does not edit here. */
const CreationFields: React.FC<Props> = ({
  apps,
  form,
  mode,
  organizations,
}) => {
  const t = useTranslations();

  return (
    <>
      <TextInput
        variant="filled"
        label={t("phoneNumber")}
        {...form.getInputProps("phoneNumber")}
      />
      <TextInput
        variant="filled"
        label={t("picture")}
        {...form.getInputProps("picture")}
      />
      {mode === "invitation" && (
        <>
          <Select
            clearable
            variant="filled"
            label={t("language")}
            data={[
              { label: "English", value: "en" },
              { label: "Italiano", value: "it" },
            ]}
            value={form.values.locale || null}
            onChange={(value) => form.setFieldValue("locale", value ?? "")}
          />
          <Select
            clearable
            searchable
            variant="filled"
            label={t("returnToApp")}
            description={t("returnToAppDescription")}
            data={apps.map((app) => ({ label: app.name, value: app.id }))}
            value={form.values.clientId || null}
            onChange={(value) => {
              const clientId = value ?? "";
              if (clientId !== form.values.clientId) {
                form.setFieldValue("targetLinkUri", "");
              }
              form.setFieldValue("clientId", clientId);
            }}
          />
          {form.values.clientId && (
            <TextInput
              variant="filled"
              label={t("targetLinkUri")}
              description={t("targetLinkUriDescription")}
              {...form.getInputProps("targetLinkUri")}
            />
          )}
        </>
      )}
      {mode === "password" && (
        <>
          <PasswordInput
            variant="filled"
            label={t("password")}
            {...form.getInputProps("password")}
          />
          <PasswordInput
            variant="filled"
            label={t("confirmPassword")}
            {...form.getInputProps("confirmPassword")}
          />
        </>
      )}
      <Select
        searchable
        clearable
        variant="filled"
        label={t("initialOrganization")}
        placeholder={t("selectOrganization")}
        data={organizationOptions(organizations)}
        value={form.values.organizationId || null}
        onChange={(value) => form.setFieldValue("organizationId", value ?? "")}
      />
      {form.values.organizationId && (
        <Autocomplete
          variant="filled"
          label={t("role")}
          data={MEMBERSHIP_ROLE_SUGGESTIONS}
          filter={membershipRoleFilter}
          {...form.getInputProps("role")}
        />
      )}
    </>
  );
};

export default CreationFields;
