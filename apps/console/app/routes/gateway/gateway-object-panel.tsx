import { useTranslations } from "@/i18n";
import type { JsonValue } from "@/services/types";
import type { GatewaySection } from "./config-utils";
import { getPathRecord, isRecord } from "./config-utils";
import type { GatewayNamedFormProps } from "./gateway-form-utils";
import LimitForm from "./limit-form";
import MiddlewareForm from "./middleware-form";
import PolicyForm from "./policy-form";
import RouterForm from "./router-form";
import ServiceForm from "./service-form";
import UpstreamForm from "./upstream-form";

interface Props extends Omit<GatewayNamedFormProps, "sectionLabel"> {
  config: JsonValue | null;
  section: GatewaySection;
}

/** The panel that creates and edits the objects of a section. */
const GatewayObjectPanel: React.FC<Props> = ({ config, section, ...props }) => {
  const t = useTranslations();
  const panel = { ...props, sectionLabel: t(section.labelKey) };
  const names = (path: string[]) =>
    Object.keys(getPathRecord(config, path)).sort();
  const limitNames = (strategies: string[]) =>
    Object.entries(getPathRecord(config, ["limits"]))
      .filter(
        ([, spec]) =>
          isRecord(spec) && strategies.includes(String(spec.strategy)),
      )
      .map(([name]) => name)
      .sort();

  switch (section.key) {
    case "limits":
      return <LimitForm {...panel} />;
    case "upstreams":
      return <UpstreamForm {...panel} />;
    case "services":
      return (
        <ServiceForm
          {...panel}
          serviceNames={names(["http", "services"])}
          upstreamNames={names(["http", "upstreams"])}
        />
      );
    case "middlewares":
      return <MiddlewareForm {...panel} />;
    case "policies":
      return (
        <PolicyForm
          {...panel}
          rateLimitNames={limitNames(["gcra", "token_bucket"])}
          quotaLimitNames={limitNames(["quota_tracker"])}
        />
      );
    default:
      return (
        <RouterForm
          {...panel}
          middlewareNames={names(["http", "middlewares"])}
          policyNames={names(["http", "policies"])}
          serviceNames={names(["http", "services"])}
        />
      );
  }
};

export default GatewayObjectPanel;
