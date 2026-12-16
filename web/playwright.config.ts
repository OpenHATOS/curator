import { defineConfig, devices } from '@playwright/test'

// `just web-e2e` starts curator-server on this address and passes it in here.
// Run without the variable, the tests expect the same default.
const baseURL = process.env.CURATOR_E2E_BASE ?? 'http://127.0.0.1:18090'

export default defineConfig({
  testDir: './e2e',
  fullyParallel: false,
  workers: 1,
  forbidOnly: !!process.env.CI,
  reporter: [['list'], ['html', { open: 'never', outputFolder: 'playwright-report' }]],
  outputDir: 'test-results',
  use: {
    baseURL,
    trace: 'retain-on-failure',
  },
  projects: [
    {
      name: 'chromium',
      use: { ...devices['Desktop Chrome'] },
    },
    {
      name: 'firefox',
      use: { ...devices['Desktop Firefox'] },
    },
  ],
})
