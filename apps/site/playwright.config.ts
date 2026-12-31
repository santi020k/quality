import { crc32 } from "node:zlib";
import { defineConfig } from "@playwright/test";

// Spread parallel worktrees across stable ports below the macOS ephemeral range.
const port = 20_000 + (crc32(import.meta.dirname) % 28_000);
export default defineConfig({
  testDir: "./tests",
  fullyParallel: true,
  timeout: 60_000,
  forbidOnly: Boolean(process.env.CI),
  retries: 0,
  workers: 2,
  reporter: "list",
  outputDir: "./test-results",
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    trace: "retain-on-failure",
    reducedMotion: "reduce",
    launchOptions: process.env.PW_CHROMIUM_CHANNEL ? { channel: process.env.PW_CHROMIUM_CHANNEL } : {},
  },
  projects: [
    { name: "desktop", use: { viewport: { width: 1440, height: 1000 } } },
    { name: "mobile", use: { viewport: { width: 375, height: 812 }, isMobile: true, hasTouch: true } },
  ],
  webServer: {
    // Applies public/_headers, so a policy that blocks a script or style fails here before a deploy.
    command: `node tests/serve-static.mjs ${port}`,
    url: `http://127.0.0.1:${port}`,
    // Fail on a collision to avoid testing a different checkout.
    reuseExistingServer: false,
    timeout: 60_000,
  },
});
