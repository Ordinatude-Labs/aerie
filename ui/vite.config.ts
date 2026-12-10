import { defineConfig } from 'vitest/config'
import vue from '@vitejs/plugin-vue'

/** The environment, declared here because this file is outside the app build. */
declare const process: { env: Record<string, string | undefined> }

/**
 * The hub API listener that the desktop browser check proxies to.
 *
 * The page under test builds its socket URL from its own origin, so the desktop
 * route has to reach the hub through the dev server. It is unset for ordinary
 * development, and then nothing is proxied.
 */
const desktopProxy = process.env.AERIE_DESKTOP_PROXY

export default defineConfig({
  plugins: [vue()],
  server: {
    host: '127.0.0.1',
    port: 5173,
    proxy:
      desktopProxy === undefined
        ? undefined
        : { '/admin/desktop': { target: desktopProxy, ws: true } },
  },
  test: {
    environment: 'jsdom',
    globals: true,
    css: false,
    setupFiles: ['src/__tests__/setup.ts'],
    include: ['src/**/*.{test,spec}.ts'],
    server: { deps: { inline: ['vuetify'] } },
    coverage: {
      provider: 'v8',
      reporter: ['lcov'],
      reportsDirectory: 'coverage',
      include: ['src/**/*.{ts,vue}'],
      exclude: ['src/**/__tests__/**', 'src/**/*.spec.ts', 'src/e2e/**'],
    },
  },
})
