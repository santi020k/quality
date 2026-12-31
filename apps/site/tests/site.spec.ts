import { fileURLToPath } from "node:url";
import AxeBuilder from "@axe-core/playwright";
import { expect, type Page, test } from "@playwright/test";
import { auditBuiltSite } from "@santi020k/site/verify";
import configSchema from "../public/quality.schema.json" with { type: "json" };
import { docsItems } from "../src/lib/docs-navigation";

declare global {
  interface Window {
    qualityNavigationProbe?: string;
    qualityReplayPending?: boolean;
  }
}

/** Records whether any example-run mark ever turns pending, so a slow runner cannot miss the 1.2s window. */
function watchReplay(page: Page) {
  return page.addInitScript(() => {
    window.qualityReplayPending = false;
    new MutationObserver((records) => {
      for (const { target, oldValue } of records) {
        if (!(target instanceof Element) || !target.closest("[data-example-run]")) continue;
        if (oldValue === "pending" || target.getAttribute("data-status") === "pending")
          window.qualityReplayPending = true;
      }
    }).observe(document, { subtree: true, attributeFilter: ["data-status"], attributeOldValue: true });
  });
}

/** Lets the page's own timers run for `ms`, to show that a held animation stays where it is. */
function idle(page: Page, ms: number) {
  return page.evaluate((delay) => new Promise<void>((resolve) => setTimeout(resolve, delay)), ms);
}

/** Collects script errors and console errors, which include resources that the site's security policy blocks. */
function collectErrors(page: Page) {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  return errors;
}

for (const theme of ["light", "dark"]) {
  for (const route of ["/", ...docsItems.map((item) => `/${item.slug}/`)]) {
    test(`${theme}: ${route} is readable, accessible, and contained`, async ({ page }) => {
      const errors = collectErrors(page);
      await page.addInitScript((value) => localStorage.setItem("quality-theme", value), theme);
      await page.goto(route);
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await expect(page.locator("main h1")).toHaveCount(1);
      await expect(page.locator("main h1")).toBeVisible();
      await expect(page.locator(".ui-icon:empty")).toHaveCount(0);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      if (route !== "/") {
        await expect(page.locator(".docs-prose")).toBeVisible();
        for (const item of docsItems)
          await expect(
            page.locator(".docs-sidebar").getByRole("link", { name: item.label, exact: true, includeHidden: true }),
          ).toHaveAttribute("href", `/${item.slug}/`);
        const markdown = await page.request.get(`${route.slice(0, -1)}.md`);
        expect(markdown.ok()).toBe(true);
      }
      const audit = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
      expect(audit.violations).toEqual([]);
      expect(errors).toEqual([]);
    });
  }
}

for (const theme of ["light", "dark"]) {
  test(`${theme}: an unknown address gets a not-found page that leads back to the guides`, async ({ page }) => {
    await page.addInitScript((value) => localStorage.setItem("quality-theme", value), theme);
    const response = await page.goto("/no-such-guide/");
    expect(response?.status()).toBe(404);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("This page does not exist.");
    await expect(page.locator('meta[name="robots"]')).toHaveAttribute("content", /noindex/);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    const audit = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
    expect(audit.violations).toEqual([]);
    await page
      .getByRole("main")
      .getByRole("link", { name: /^Getting started/ })
      .click();
    await expect(page).toHaveURL(/\/getting-started\/$/);
  });
}

test("every internal link, section link, and image in the build has a target", async ({ isMobile }) => {
  test.skip(isMobile, "Reads the build, not a viewport");
  const { findings } = await auditBuiltSite({
    distDir: fileURLToPath(new URL("../.astro-dist", import.meta.url)),
    requiredRoutes: ["/", "/404.html", ...docsItems.map((item) => `/${item.slug}/`)],
    siteUrl: "https://quality.santi020k.com",
    requireLlmsTxt: true,
    // The site writes sitemap.xml, and `santi-og audit` checks that it lists every page.
    requireSitemap: false,
    checkSitemapCoverage: false,
  });
  expect(findings).toEqual([]);
});

test("the build sends its security, caching, and canonical headers", async ({ request }) => {
  const headers = async (path: string) => (await request.get(path)).headers();
  expect((await headers("/"))["content-security-policy"]).toContain("frame-ancestors 'none'");
  expect((await headers("/og/pages/index.webp"))["cache-control"]).toContain("immutable");
  expect((await headers("/commands.md")).link).toBe('<https://quality.santi020k.com/commands/>; rel="canonical"');
  expect((await headers("/install.sh"))["content-type"]).toBe("text/plain; charset=utf-8");
});

test("both configuration schema URLs serve the checked-in Quality 6 policy", async ({ request }) => {
  for (const path of ["/quality.schema.json", "/quality-v6.schema.json"]) {
    const response = await request.get(path);
    expect(response.ok()).toBe(true);
    expect(await response.json()).toEqual({ ...configSchema, $id: new URL(path, configSchema.$id).href });
  }
});

test("wide guide tables have named keyboard scroll regions", async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 760 });
  await page.goto("/stack/");
  const tables = page.locator(".docs-prose table");
  const regions = page.locator('.docs-prose .table-scroll[role="region"][tabindex="0"]');
  expect(await tables.count()).toBeGreaterThan(1);
  await expect(regions).toHaveCount(await tables.count());
  const labels = await regions.evaluateAll((nodes) => nodes.map((node) => node.getAttribute("aria-label")));
  expect(labels.every(Boolean)).toBe(true);
  expect(new Set(labels).size).toBe(labels.length);
  await regions.first().focus();
  await expect(regions.first()).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => regions.first().evaluate((region) => region.scrollLeft)).toBeGreaterThan(0);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("the homepage links directly to the Quality 6 upgrade guide", async ({ page }) => {
  await page.goto("/");
  const upgrade = page.getByRole("main").getByRole("link", { name: "Upgrade to Quality 6", exact: true });
  await expect(upgrade).toBeInViewport({ ratio: 1 });
  await upgrade.click();
  await expect(page).toHaveURL(/\/upgrading-to-quality-6\/$/);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Upgrade to Quality 6");
});

test("the header names the product once and the headline carries the message", async ({ page }) => {
  await page.goto("/");
  const home = page.getByRole("banner").getByRole("link", { name: "Quality by santi020k home", exact: true });
  await expect(home).toHaveText("Quality by santi020k");
  await expect(home).toBeInViewport({ ratio: 1 });
  await expect(home.locator("img")).toHaveJSProperty("complete", true);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(/^One command\. Every\stool\.$/);
  await expect(page.locator('main img[src="/logo.svg"]')).toHaveCount(0);
  await expect(page.locator(".hero-preview")).toContainText("7 tools passed.");
});

test("the example run replays its tools and settles on the finished run", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await watchReplay(page);
  await page.goto("/");
  const run = page.locator("[data-example-run]");
  const marks = run.locator('[data-slot="dot-status"]');
  await expect(marks).toHaveCount(7);
  await expect.poll(() => page.evaluate(() => window.qualityReplayPending)).toBe(true);
  await expect(run).toHaveAttribute("data-phase", "done", { timeout: 5000 });
  for (const mark of await marks.all()) await expect(mark).toHaveAttribute("data-status", "success");
  await expect(page.locator(".demo-panel [data-slot='dot-field']")).toHaveCount(1);
});

test("the example run stays finished and still with reduced motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  const run = page.locator("[data-example-run]");
  await expect(run).toHaveAttribute("data-ready", "true");
  await expect(run).toHaveAttribute("data-phase", "done");
  for (const mark of await run.locator('[data-slot="dot-status"]').all()) {
    await expect(mark).toHaveAttribute("data-status", "success");
  }
  await expect(page.locator('.demo-panel [data-slot="motion-toggle"]')).toBeHidden();
});

test("the motion toggle pauses from the keyboard and the choice survives a reload", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await watchReplay(page);
  await page.goto("/");
  const run = page.locator("[data-example-run]");
  const toggle = page.locator(".demo-panel").getByRole("button", { name: "Pause motion", exact: true });
  await expect(run).toHaveAttribute("data-phase", "done", { timeout: 5000 });
  await expect(toggle).toHaveAttribute("aria-pressed", "false");
  await toggle.focus();
  await page.keyboard.press("Enter");
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator("html")).toHaveAttribute("data-ui-motion", "reduce");
  await page.reload();
  await expect(page.locator("html")).toHaveAttribute("data-ui-motion", "reduce");
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  await expect(run).toHaveAttribute("data-ready", "true");
  await page.waitForLoadState("networkidle");
  await expect(run).toHaveAttribute("data-phase", "done");
  expect(await page.evaluate(() => window.qualityReplayPending)).toBe(false);
  await toggle.focus();
  await page.keyboard.press("Space");
  await expect(toggle).toHaveAttribute("aria-pressed", "false");
  await expect(page.locator("html")).not.toHaveAttribute("data-ui-motion", "reduce");
});

test("the agent session replay pauses and resumes from the keyboard", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.goto("/");
  const replay = page.locator("[data-run-replay]");
  const pause = replay.locator("[data-replay-pause]");
  await expect(pause).toBeHidden();
  await replay.scrollIntoViewIfNeeded();
  await expect(replay).toHaveAttribute("data-phase", "playing");
  await expect(pause).toBeVisible();
  await expect(pause).toHaveAccessibleName("Pause");
  await pause.focus();
  await page.keyboard.press("Enter");
  await expect(replay).toHaveAttribute("data-paused", "true");
  await expect(pause).toHaveAccessibleName("Resume");
  const shown = () => replay.locator('[data-step][data-shown="true"]').count();
  const held = await shown();
  await idle(page, 1500);
  expect(await shown()).toBe(held);
  await expect(replay).toHaveAttribute("data-phase", "playing");
  await page.keyboard.press("Space");
  await expect(replay).not.toHaveAttribute("data-paused", "true");
  await expect(pause).toHaveAccessibleName("Pause");
  await expect(replay).toHaveAttribute("data-phase", "done", { timeout: 15000 });
  await expect(pause).toBeHidden();
  await expect(replay.getByRole("button", { name: "Replay", exact: true })).toBeFocused();
  const stage = replay.getByRole("progressbar", { name: "Session stage" });
  await expect(stage).toHaveAttribute("aria-valuenow", "100");
  await expect(stage).toHaveAttribute("aria-valuetext", "All 4 stages done");
  await expect(replay.locator("[data-replay-summary]")).toBeVisible();
});

test("replay progress follows the session through pause, completion and restart", async ({ page }) => {
  await page.clock.install({ time: new Date("2026-01-01T00:00:00Z") });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  const replay = page.locator("[data-run-replay]");
  const progress = replay.getByRole("progressbar", { name: "Session stage" });
  const summary = replay.locator("[data-replay-summary]");
  const pause = replay.locator("[data-replay-pause]");
  const again = replay.getByRole("button", { name: "Replay", exact: true });
  const expectStage = async (text: string, percent: number) => {
    await expect(progress).toHaveAttribute("aria-valuetext", text);
    await expect(progress).toHaveAttribute("aria-valuenow", String(percent));
  };

  await expect(replay).toHaveAttribute("data-ready", "true");
  await page.clock.pauseAt(new Date("2026-01-01T01:00:00Z"));
  await expectStage("All 4 stages done", 100);
  await expect(summary.locator('[data-slot="stat-value"]')).toHaveText("0");
  await expect(summary).toContainText("Findings left");
  await expect(summary).toContainText("First run 3");

  await again.click();
  await expect(summary).toBeHidden();
  await page.clock.runFor(1000);
  await pause.click();
  await page.clock.runFor(5000);
  await expectStage("Edit, stage 1 of 4", 25);
  await pause.click();

  // Sample each stage just after the corresponding command or edit appears.
  await page.clock.runFor(1100);
  await expectStage("Check, stage 2 of 4", 50);
  await page.clock.runFor(1500);
  await expectStage("Fix, stage 3 of 4", 75);
  await page.clock.runFor(2400);
  await expectStage("Verify, stage 4 of 4", 100);
  await expect(summary).toBeHidden();
  await page.clock.runFor(1100);
  await expectStage("All 4 stages done", 100);
  await expect(summary).toBeVisible();

  await again.click();
  await expectStage("Edit, stage 1 of 4", 25);
  await expect(summary).toBeHidden();
});

const withoutJavaScript = test.extend({ javaScriptEnabled: false });

withoutJavaScript("the agent session replay renders finished without JavaScript", async ({ page }) => {
  await page.goto("/");
  const replay = page.locator("[data-run-replay]");
  await expect(replay).toHaveAttribute("data-phase", "done");
  await expect(replay.getByRole("progressbar", { name: "Session stage" })).toHaveAttribute("aria-valuenow", "100");
  await expect(replay.locator("[data-replay-summary]")).toBeVisible();
  await expect(replay.locator("[data-step]:visible")).toHaveCount(await replay.locator("[data-step]").count());
});

test("the agent session replay waits for Replay with reduced motion and can still be paused", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  const replay = page.locator("[data-run-replay]");
  const pause = replay.locator("[data-replay-pause]");
  await expect(replay).toHaveAttribute("data-ready", "true");
  await replay.scrollIntoViewIfNeeded();
  await idle(page, 500);
  await expect(replay).toHaveAttribute("data-phase", "done");
  await expect(pause).toBeHidden();
  await replay.getByRole("button", { name: "Replay", exact: true }).click();
  await expect(replay).toHaveAttribute("data-phase", "playing");
  await pause.click();
  await expect(replay).toHaveAttribute("data-paused", "true");
  await expect(pause).toHaveAccessibleName("Resume");
});

test("theme and interactive controls survive client navigation and history", async ({ page }, testInfo) => {
  await page.goto("/");
  const toolbar = page.locator('meta[name="theme-color"]');
  await page.evaluate(() => {
    window.qualityNavigationProbe = "alive";
  });
  await page.getByRole("button", { name: "Toggle color theme" }).click();
  const theme = await page.locator("html").getAttribute("data-theme");
  const canvas = await page
    .locator("html")
    .evaluate((root) => getComputedStyle(root).getPropertyValue("--canvas").trim());
  await expect(toolbar).toHaveAttribute("content", `hsl(${canvas})`);
  await page.getByRole("link", { name: "Get started", exact: true }).click();
  await expect(page).toHaveURL(/\/getting-started\//);
  expect(await page.evaluate(() => window.qualityNavigationProbe)).toBe("alive");
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme ?? "dark");
  await expect(toolbar).toHaveAttribute("content", `hsl(${canvas})`);
  if (testInfo.project.name === "mobile") {
    await page.getByRole("button", { name: "Open navigation" }).click();
    const menu = page.getByRole("dialog", { name: "Find your next step." });
    await expect(menu).toBeVisible();
    await menu.getByRole("link", { name: "Language-aware presets", exact: true }).click();
  } else {
    await page.locator(".docs-sidebar").getByRole("link", { name: "Language-aware presets", exact: true }).click();
  }
  await expect(page).toHaveURL(/\/presets\//);
  await expect(page.locator("body")).not.toHaveCSS("overflow", "hidden");
  await page.goBack();
  await expect(page).toHaveURL(/\/getting-started\//);
  await page.getByRole("button", { name: "Toggle color theme" }).click();
  await expect(page.locator("html")).not.toHaveAttribute("data-theme", theme ?? "dark");
});

test("mobile menu accepts pointer and keyboard input before the dialog controller loads", async ({
  page,
}, testInfo) => {
  test.skip(testInfo.project.name !== "mobile", "Mobile navigation contract");
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const { promise: controllerGate, resolve: releaseController } = Promise.withResolvers<void>();
  await page.route("**/_astro/dialogs.*.js", async (route) => {
    await controllerGate;
    await route.continue();
  });
  const controllerRequested = page.waitForRequest("**/_astro/dialogs.*.js");
  try {
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await controllerRequested;
    const trigger = page.getByRole("button", { name: "Open navigation" });
    const menu = page.getByRole("dialog", { name: "Find your next step." });
    await trigger.click();
    await expect(menu).toBeVisible();
    expect(await menu.evaluate((element) => element.matches(":modal"))).toBe(true);
    await menu.getByRole("button", { name: "Close navigation" }).click();
    await expect(menu).not.toBeVisible();
    await trigger.focus();
    await page.keyboard.press("Enter");
    await expect(menu).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(menu).not.toBeVisible();
    await expect(trigger).toBeFocused();
    const controllerLoaded = page.waitForResponse("**/_astro/dialogs.*.js");
    releaseController();
    await controllerLoaded;
    await page.waitForLoadState("networkidle");
    // Simulate a browser without native commands after Lumen has loaded.
    for (const button of [trigger, page.getByRole("button", { name: "Close navigation", includeHidden: true })]) {
      await button.evaluate((element) => {
        element.removeAttribute("command");
        element.removeAttribute("commandfor");
      });
    }
    await trigger.click();
    await expect(menu).toBeVisible();
    await menu.getByRole("button", { name: "Close navigation" }).click();
    await expect(menu).not.toBeVisible();
    expect(errors).toEqual([]);
  } finally {
    releaseController();
  }
});

test("mobile menu isolates background focus, escapes, and opens again after a page swap", async ({
  page,
}, testInfo) => {
  test.skip(testInfo.project.name !== "mobile", "Mobile navigation contract");
  await page.goto("/");
  const trigger = page.getByRole("button", { name: "Open navigation" });
  await trigger.click();
  const menu = page.getByRole("dialog", { name: "Find your next step." });
  await expect(menu).toBeVisible();
  expect(await menu.evaluate((element) => element.matches(":modal"))).toBe(true);
  const close = menu.getByRole("button", { name: "Close navigation" });
  await expect(close).toBeInViewport({ ratio: 1 });
  await expect(menu.getByRole("heading", { name: "Find your next step." })).toBeInViewport({ ratio: 1 });
  const audit = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(audit.violations).toEqual([]);
  await expect(close).toBeFocused();
  await trigger.evaluate((element) => element.focus());
  await expect(close).toBeFocused();
  for (const direction of ["Tab", "Shift+Tab"]) {
    await (direction === "Tab" ? menu.getByRole("link").last() : close).focus();
    for (let index = 0; index < 3; index++) {
      await page.keyboard.press(direction);
      // Native modal dialogs may visit browser chrome, but never the background page.
      expect(
        await menu.evaluate(
          (element) =>
            element.contains(document.activeElement) ||
            (document.activeElement === document.body && !document.hasFocus()),
        ),
      ).toBe(true);
    }
    expect(await menu.evaluate((element) => element.contains(document.activeElement))).toBe(true);
  }
  await close.focus();
  await page.keyboard.press("Escape");
  await expect(menu).not.toBeVisible();
  await expect(trigger).toBeFocused();
  await trigger.click();
  await menu.getByRole("link", { name: "Commands", exact: true }).click();
  await expect(page).toHaveURL(/\/commands\//);
  await page.getByRole("button", { name: "Open navigation" }).click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.getByRole("button", { name: "Close navigation" }).click();
  await expect(page.getByRole("dialog")).not.toBeVisible();
});

test("docs anchors, source links and protected external links retain their targets", async ({ page }) => {
  await page.goto("/getting-started/");
  const toc = page.locator('.docs-toc a[href^="#"]').first();
  if (await toc.isVisible()) {
    const href = await toc.getAttribute("href");
    await toc.click();
    expect(new URL(page.url()).hash).toBe(href);
  }
  const links = page.locator('.docs-prose a[href^="https://"]');
  for (const link of await links.all()) {
    const href = await link.getAttribute("href");
    if (href && new URL(href).origin !== "https://quality.santi020k.com") {
      await expect(link).toHaveAttribute("target", "_blank");
      await expect(link).toHaveAttribute("rel", /noopener/);
      await expect(link).toHaveAttribute("rel", /noreferrer/);
    }
  }
});

test("section permalinks point at the headings the outline and search use", async ({ page }) => {
  await page.goto("/configuration/");
  const permalink = page.getByRole("link", { name: "Link to section: Tool settings", exact: true });
  await expect(permalink).toHaveAttribute("href", "#tool-settings");
  await expect(page.locator("h2#tool-settings")).toHaveText("Tool settings");
  await permalink.focus();
  await expect(permalink).toBeVisible();
  await permalink.press("Enter");
  expect(new URL(page.url()).hash).toBe("#tool-settings");
});

test("site search opens from the keyboard and follows a section result", async ({ page }) => {
  const errors = collectErrors(page);
  await page.goto("/getting-started/");
  await page.waitForLoadState("networkidle");
  await page.locator("main h1").click();
  await page.keyboard.press("ControlOrMeta+k");
  const dialog = page.getByRole("dialog", { name: "Search the documentation" });
  await expect(dialog).toBeVisible();
  const field = dialog.getByRole("searchbox", { name: "Search guides" });
  await expect(field).toBeFocused();
  await field.fill("upgrade");
  await expect(dialog.getByRole("link").first()).toHaveAttribute("href", /\/upgrading-to-quality-6\/$/);
  await field.fill("pawl integration");
  const result = dialog.getByRole("link", { name: /^Pawl integration/ });
  await expect(result).toBeVisible();
  await expect(result).toHaveAttribute("href", /\/adapters\/#pawl-integration$/);
  await field.press("ArrowDown");
  await expect(dialog.getByRole("link").first()).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/\/adapters\/#pawl-integration$/);
  await expect(dialog).not.toBeVisible();
  await page.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Search the documentation" })).toBeVisible();
  const audit = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(audit.violations).toEqual([]);
  expect(errors).toEqual([]);
});

test("the last sidebar link is reachable by scrolling a short desktop page", async ({ page, isMobile }) => {
  test.skip(isMobile, "Desktop sidebar");
  await page.setViewportSize({ width: 1280, height: 600 });
  await page.goto("/getting-started/");
  const sidebar = page.locator(".docs-sidebar");
  const lastLink = sidebar.getByRole("link").last();
  expect(await sidebar.evaluate((element) => element.scrollHeight)).toBeLessThanOrEqual(
    await sidebar.evaluate((element) => element.clientHeight),
  );
  await lastLink.scrollIntoViewIfNeeded();
  await expect(lastLink).toBeInViewport({ ratio: 1 });
  expect(await sidebar.evaluate((element) => element.scrollTop)).toBe(0);
});

test("the back-to-top button leaves the last footer line readable and returns to the title", async ({ page }) => {
  await page.goto("/stack/");
  await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
  const button = page.locator(".docs-back-to-top");
  await expect(button).toHaveAttribute("data-state", "visible");
  await expect(button.locator("svg > *")).not.toHaveCount(0);
  const top = (await button.boundingBox())?.y ?? 0;
  for (const text of await page.locator(".footer-colophon > span").all()) {
    const line = await text.boundingBox();
    expect(line && line.y + line.height).toBeLessThanOrEqual(top);
  }

  await button.click();
  await expect.poll(() => page.evaluate(() => scrollY)).toBe(0);
  await expect(page.locator("#docs-page-title")).toBeFocused();
});

test("320px and enlarged text keep the entire page within the viewport", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 700 });
  for (const route of ["/", "/adapters/", "/commands/"]) {
    await page.goto(route);
    await page.evaluate(() => {
      document.documentElement.style.fontSize = "125%";
    });
    await expect(page.locator("html")).toHaveCSS("font-size", "20px");
    if (route === "/") {
      const heading = await page
        .locator(".hero-title")
        .evaluate((element) => ({ width: element.clientWidth, content: element.scrollWidth }));
      expect(heading.content, "The enlarged heading must fit its own container").toBeLessThanOrEqual(heading.width);
      for (const tabs of await page.getByRole("tablist").all()) {
        expect(await tabs.evaluate((list) => list.scrollWidth <= list.clientWidth), "All tab labels fit").toBe(true);
      }
    }
    const layout = await page.evaluate(() => ({
      width: document.documentElement.scrollWidth,
      overflow: [...document.querySelectorAll("body *")]
        .filter((element) => element.getBoundingClientRect().right > innerWidth)
        .map((element) => ({
          tag: element.tagName,
          class: element.getAttribute("class"),
          right: element.getBoundingClientRect().right,
        })),
    }));
    expect(
      layout.width,
      `${route} overflows at 320px with enlarged text: ${JSON.stringify(layout.overflow)}`,
    ).toBeLessThanOrEqual(320);
  }
});

test("Lumen command tabs support keyboard selection and copying after navigation", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("/");
  const copy = page.getByRole("button", { name: "Copy check command", exact: true });
  await copy.click();
  await expect(page.getByRole("button", { name: "Command copied", exact: true })).toBeVisible();
  await expect
    .poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toBe("quality check --changed origin/main");
  const first = page.getByRole("tab", { name: "First run", exact: true });
  await first.focus();
  await page.keyboard.press("ArrowRight");
  const changes = page.getByRole("tab", { name: "Your changes", exact: true });
  await expect(changes).toHaveAttribute("aria-selected", "true");
  const quickstartPanel = page.locator(".examples").getByRole("tabpanel").filter({ visible: true });
  await expect(quickstartPanel).toContainText("quality format --changed");
  await quickstartPanel.getByRole("button").click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toContain("quality format --changed");
  await page.getByRole("link", { name: "Get started", exact: true }).click();
  await expect(page).toHaveURL(/\/getting-started\//);
  await expect(page.locator("main h1")).toHaveText("Getting started");
  await page.goBack();
  await expect(page).toHaveURL("/");
  await page.getByRole("tab", { name: "A useful report", exact: true }).click();
  await expect(quickstartPanel).toContainText("quality check --format agent");
});

test("companion workflow examples switch and copy independently of quickstart", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("/");
  const companion = page.locator(".companion-section");
  await companion.getByRole("tab", { name: "Your tools", exact: true }).focus();
  await page.keyboard.press("ArrowRight");
  await expect(companion.getByRole("tab", { name: "With Pawl", exact: true })).toHaveAttribute("aria-selected", "true");
  const panel = companion.getByRole("tabpanel").filter({ visible: true });
  await expect(panel).toContainText("args: [--silent, exec, pawl, check, --ci, --format, json]");
  await expect(panel).toContainText("args: [run, verify]");
  await panel.getByRole("button").click();
  await expect
    .poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toContain("args: [--silent, exec, pawl, check, --ci, --format, json]");
  await expect(page.getByRole("tab", { name: "First run", exact: true })).toHaveAttribute("aria-selected", "true");
  await companion.getByRole("tab", { name: "Run it", exact: true }).click();
  await expect(panel).toContainText("quality doctor");
  await expect(companion.getByRole("link", { name: "Explore Pawl", exact: true })).toHaveAttribute(
    "href",
    "https://pawl.santi020k.com",
  );
});

test("motion-enabled navigation retains readable content and working controls", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.goto("/");
  await expect(page.locator(".hero-preview")).toBeVisible();
  await page.getByRole("link", { name: "Get started", exact: true }).click();
  await expect(page.locator(".docs-prose")).toBeVisible();
  await page.getByRole("button", { name: "Toggle color theme" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
});

test("Markdown syntax highlighting follows the selected theme", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("quality-theme", "light"));
  await page.goto("/getting-started/");
  const code = page.locator(".docs-prose pre").first();
  const light = await code.evaluate((element) => getComputedStyle(element).backgroundColor);
  await page.getByRole("button", { name: "Toggle color theme" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await expect.poll(() => code.evaluate((element) => getComputedStyle(element).backgroundColor)).not.toBe(light);
});

test("theme survives navigation when browser storage is unavailable", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "light" });
  await page.addInitScript(() => {
    Storage.prototype.getItem = () => {
      throw new DOMException("Storage is blocked", "SecurityError");
    };
    Storage.prototype.setItem = () => {
      throw new DOMException("Storage is blocked", "SecurityError");
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Toggle color theme" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await page.getByRole("link", { name: "Get started", exact: true }).click();
  await expect(page).toHaveURL(/\/getting-started\//);
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await page.getByRole("button", { name: "Toggle color theme" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
});

for (const colorScheme of ["light", "dark"] as const) {
  test(`the skip link is readable when it has focus in ${colorScheme} mode`, async ({ page }) => {
    await page.emulateMedia({ colorScheme, reducedMotion: "reduce" });
    await page.goto("/");
    const link = page.locator('[data-slot="skip-link"]');
    await link.focus();
    await expect(link).toBeInViewport();
    // axe reports text in the color of its background as incomplete, not as a violation, so require a pass.
    const { passes } = await new AxeBuilder({ page })
      .include('[data-slot="skip-link"]')
      .withRules(["color-contrast"])
      .analyze();
    expect(passes.map(({ id }) => id)).toContain("color-contrast");
  });
}
