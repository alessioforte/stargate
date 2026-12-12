import { parseArgs } from "node:util";
import path from "node:path";

export const widths = {
  desktop: { width: 1440, height: 900 },
  phone: { width: 390, height: 844 },
};

export function options(root) {
  const { values } = parseArgs({
    options: {
      output: { type: "string" },
      view: { type: "string" },
      themes: { type: "string", default: "light,dark" },
      widths: { type: "string", default: "desktop,phone" },
      readme: { type: "boolean", default: false },
      help: { type: "boolean", default: false },
    },
  });
  if (values.help) {
    console.log(
      "node .github/browser-forms/console-screenshots/run.mjs [--output DIR] [--view NAME[,NAME]] [--themes light,dark] [--widths desktop,phone] [--readme]",
    );
    process.exit(0);
  }
  if (
    values.readme &&
    (values.output ||
      values.view ||
      values.themes !== "light,dark" ||
      values.widths !== "desktop,phone")
  ) {
    throw new Error(
      "--readme uses a fixed output, view set, themes and desktop width",
    );
  }
  function select(value, allowed, label) {
    const selected = [...new Set(value.split(","))];
    if (selected.some((name) => !allowed.includes(name))) {
      throw new Error(
        `Unknown ${label}: ${value}; choose ${allowed.join(",")}`,
      );
    }
    return selected;
  }
  const output = path.resolve(
    root,
    values.output ?? "target/console-screenshots",
  );
  return {
    output,
    images: values.readme ? path.join(root, "docs/assets/screenshots") : output,
    views: values.view?.split(","),
    themes: select(values.themes, ["light", "dark"], "theme"),
    widths: values.readme
      ? ["desktop"]
      : select(values.widths, Object.keys(widths), "width"),
    readme: values.readme,
  };
}
