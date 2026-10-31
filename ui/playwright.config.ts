import { defineConfig } from '@playwright/test'

/**
 * The configuration for the desktop browser check.
 *
 * The check does not start the dev server. `scripts/desktop-browser-e2e.sh`
 * starts a real hub, a real agent, and the Vite dev server, then hands the page
 * address, the session, the ticket, and the screenshot path in through the
 * environment. The suite runs one test, in one worker, so a one-use ticket is
 * spent exactly once.
 */
export default defineConfig({
  testDir: './e2e',
  timeout: 300_000,
  expect: { timeout: 240_000 },
  fullyParallel: false,
  workers: 1,
  retries: 0,
  reporter: 'list',
  use: {
    browserName: 'chromium',
    headless: true,
    viewport: { width: 1280, height: 1024 },
    trace: 'off',
    video: 'off',
    screenshot: 'off',
  },
})
