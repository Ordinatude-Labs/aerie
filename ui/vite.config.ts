import { defineConfig } from 'vitest/config'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  server: { host: '127.0.0.1', port: 5173 },
  test: {
    environment: 'jsdom',
    globals: true,
    css: false,
    setupFiles: ['src/__tests__/setup.ts'],
    server: { deps: { inline: ['vuetify'] } },
  },
})
