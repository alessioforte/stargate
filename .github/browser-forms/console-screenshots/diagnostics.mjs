import { stripVTControlCharacters } from "node:util";

export function diagnosticText(text) {
  return stripVTControlCharacters(text)
    .replace(/data:[^\s'"]+/g, "data:[omitted]")
    .replace(/https?:\/\/[^\s'"<>]+/g, (value) => {
      try {
        const url = new URL(value);
        return `${url.origin}${url.pathname}`;
      } catch {
        return "[URL omitted]";
      }
    });
}

export function watch(page, entry) {
  // Keep paths and status, never OAuth codes, bearer tokens or emailed links.
  const location = (url) => new URL(url).pathname;
  const consoleError = (message) => {
    if (message.type() === "error")
      entry.browserErrors.push(diagnosticText(message.text()));
  };
  const pageError = (error) =>
    entry.browserErrors.push(diagnosticText(error.message));
  const failed = (request) =>
    entry.failedRequests.push({
      method: request.method(),
      path: location(request.url()),
      error: request.failure()?.errorText,
    });
  const response = (response) => {
    if (response.status() >= 400)
      entry.failedRequests.push({
        method: response.request().method(),
        path: location(response.url()),
        status: response.status(),
      });
  };
  page.on("console", consoleError);
  page.on("pageerror", pageError);
  page.on("requestfailed", failed);
  page.on("response", response);
  return () => {
    page.off("console", consoleError);
    page.off("pageerror", pageError);
    page.off("requestfailed", failed);
    page.off("response", response);
  };
}

export async function overflow(page) {
  return page.evaluate(() => {
    const viewport = document.documentElement.clientWidth;
    const documentWidth = Math.max(
      document.documentElement.scrollWidth,
      document.body.scrollWidth,
    );
    return {
      viewport,
      documentWidth,
      pixels: Math.max(0, documentWidth - viewport),
      elements: [...document.querySelectorAll("body *")]
        .filter((element) => {
          const rect = element.getBoundingClientRect();
          return (
            rect.width > 0 &&
            rect.right > viewport + 1 &&
            getComputedStyle(element).position !== "fixed"
          );
        })
        .slice(0, 12)
        .map((element) => ({
          tag: element.tagName.toLowerCase(),
          class: element.className,
          right: Math.round(element.getBoundingClientRect().right),
        })),
    };
  });
}
