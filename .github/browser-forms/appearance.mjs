import assert from "node:assert/strict";

const LANGUAGE_KEY = "stargate.auth.language";
const SCHEME_KEY = "mantine-color-scheme-value";

async function scheme(page, expected) {
  await page.waitForFunction(
    (value) => document.documentElement.dataset.mantineColorScheme === value,
    expected,
  );
}

async function language(page, expected) {
  await page
    .getByRole("button", {
      name: expected === "it" ? "Seleziona lingua" : "Select language",
      exact: true,
    })
    .waitFor();
  assert.equal(await page.locator("html").getAttribute("lang"), expected);
}

async function selectLanguage(page, from, to) {
  await page
    .getByRole("button", {
      name: from === "it" ? "Seleziona lingua" : "Select language",
      exact: true,
    })
    .click();
  await page
    .getByRole("menuitem", {
      name:
        to === "it"
          ? from === "it"
            ? "Italiano"
            : "Italian"
          : from === "it"
            ? "Inglese"
            : "English",
      exact: true,
    })
    .click();
  await language(page, to);
}

/** Real built pages exercise the initializer, Mantine and hydration together. */
export async function checkAppearance(browser, issuer) {
  for (const theme of ["light", "dark"]) {
    for (const route of ["login", "logout", "signed-out"]) {
      const context = await browser.newContext({
        ignoreHTTPSErrors: true,
        colorScheme: theme === "dark" ? "light" : "dark",
        locale: "en-US",
      });
      try {
        await context.addInitScript(
          ({ languageKey, schemeKey, opposite, savedLanguage }) => {
            localStorage.setItem(languageKey, savedLanguage);
            localStorage.setItem(schemeKey, opposite);
            window.appearanceFrames = [];
            const sample = () => {
              if (document.getElementById("root")?.firstElementChild) {
                window.appearanceFrames.push(
                  document.documentElement.dataset.mantineColorScheme,
                );
              }
              if (window.appearanceFrames.length < 30)
                requestAnimationFrame(sample);
            };
            requestAnimationFrame(sample);
          },
          {
            languageKey: LANGUAGE_KEY,
            schemeKey: SCHEME_KEY,
            opposite: theme === "dark" ? "light" : "dark",
            savedLanguage: route === "logout" ? "it" : "en",
          },
        );
        const page = await context.newPage();
        const errors = [];
        page.on("pageerror", (error) => errors.push(error.message));
        page.on("console", (message) => {
          if (message.type() === "error") errors.push(message.text());
        });
        await page.goto(
          `${issuer}/auth/${route}?ui_locales=fr%20it-IT%20en&color_scheme=${theme}&flow=render-${route}-${theme}`,
        );
        await language(page, "it");
        await scheme(page, theme);
        assert.equal(await page.locator("script:not([src])").count(), 0);
        await page.waitForFunction(() => window.appearanceFrames.length >= 5);
        assert.ok(
          (await page.evaluate(() => window.appearanceFrames)).every(
            (value) => value === theme,
          ),
          `${route} changed theme after its first frame`,
        );
        assert.equal(
          await page.evaluate((key) => localStorage.getItem(key), LANGUAGE_KEY),
          route === "logout" ? "it" : "en",
        );
        assert.equal(
          await page.evaluate((key) => localStorage.getItem(key), SCHEME_KEY),
          theme === "dark" ? "light" : "dark",
        );
        assert.deepEqual(errors, [], `${route} browser errors`);
      } finally {
        await context.close();
      }
    }
  }

  // Browser, saved preference, URL hint and a manual choice in this flow.
  const context = await browser.newContext({
    ignoreHTTPSErrors: true,
    locale: "it-IT",
    colorScheme: "dark",
  });
  try {
    const page = await context.newPage();
    await page.goto(`${issuer}/auth/login`);
    await language(page, "it");
    await scheme(page, "dark");
    await page.evaluate(
      ({ languageKey, schemeKey }) => {
        localStorage.setItem(languageKey, "en");
        localStorage.setItem(schemeKey, "light");
      },
      { languageKey: LANGUAGE_KEY, schemeKey: SCHEME_KEY },
    );
    await page.goto(`${issuer}/auth/login?flow=saved-preferences`);
    await language(page, "en");
    await scheme(page, "light");
    const entry = `${issuer}/auth/login?flow=application-preferences&ui_locales=it&color_scheme=dark`;
    await page.goto(entry);
    await language(page, "it");
    await scheme(page, "dark");
    await selectLanguage(page, "it", "en");
    await page
      .getByRole("button", { name: "Toggle theme", exact: true })
      .click();
    await scheme(page, "light");
    await page.reload();
    await language(page, "en");
    await scheme(page, "light");
    await page.goto(`${issuer}/auth/reset-password`);
    await language(page, "en");
    await scheme(page, "light");
    await page.goto(
      `${issuer}/auth/login?flow=another-application&ui_locales=it&color_scheme=dark`,
    );
    await language(page, "it");
    await scheme(page, "dark");

    for (const route of ["signup", "change-password"]) {
      await page.goto(`${issuer}/auth/${route}`);
      await language(page, "it");
      await scheme(page, "dark");
      await page.reload();
      await language(page, "it");
      await scheme(page, "dark");
    }

    // Unknown and hostile values select the saved preferences and stay out
    // of the DOM. Even an oversized locale list is only an optional hint.
    for (const value of [
      "unknown",
      '<svg onload="window.injected=true">',
      "it ".repeat(1000),
    ]) {
      const params = new URLSearchParams({
        flow: `invalid-${value.length}`,
        ui_locales: value,
        color_scheme: value,
      });
      await page.goto(`${issuer}/auth/login?${params}`);
      await language(page, "en");
      await scheme(page, "light");
      assert.equal(await page.evaluate(() => window.injected), undefined);
      assert.ok(!(await page.locator("body").textContent()).includes(value));
    }

    // Visible validation errors and API feedback translate without resubmit.
    await page.goto(`${issuer}/auth/login?flow=validation&ui_locales=en`);
    await language(page, "en");
    await page.locator('button[type="submit"]').click();
    await page
      .getByText("Username must be at least 3 characters", { exact: true })
      .waitFor();
    await selectLanguage(page, "en", "it");
    await page
      .getByText("Lo username deve contenere almeno 3 caratteri", {
        exact: true,
      })
      .waitFor();
    await page.locator('input[name="username"]').fill("unknown@example.com");
    await page
      .locator('input[name="password"]')
      .fill("Incorrect-Password-9281!");
    await page.locator('button[type="submit"]').click();
    await page.getByRole("alert").waitFor();
    const italian = await page.getByRole("alert").textContent();
    await selectLanguage(page, "it", "en");
    await page.waitForFunction(
      (previous) =>
        document.querySelector('[role="alert"]')?.textContent !== previous,
      italian,
    );
    assert.match(
      await page.getByRole("alert").textContent(),
      /Invalid username or password/,
    );

    await page.goto(
      `${issuer}/auth/reset-password?flow=reset-feedback&ui_locales=en`,
    );
    await language(page, "en");
    await page.locator('input[type="email"]').fill("unknown@example.com");
    await page.locator('button[type="submit"]').click();
    await page.getByRole("alert").waitFor();
    const english = await page.getByRole("alert").textContent();
    await selectLanguage(page, "en", "it");
    await page.waitForFunction(
      (previous) =>
        document.querySelector('[role="alert"]')?.textContent !== previous,
      english,
    );
    assert.match(
      await page.getByRole("alert").textContent(),
      /inviato un link per reimpostare/,
    );
  } finally {
    await context.close();
  }
  console.log(
    "appearance: preference precedence, first frames, hydration and live translations passed",
  );
}
