import { expect, test, type Locator, type Page } from '@playwright/test'

const ADMIN_PASSWORD = 'e2e'
const WARNING = 'ranks above local "private"'

// The member rows of the precedence editor, top to bottom, by repo name.
function memberRows(page: Page): Locator {
  return page.locator('li[data-member]')
}

async function memberOrder(page: Page): Promise<string[]> {
  return memberRows(page).evaluateAll((rows) =>
    rows.map((row) => (row as HTMLElement).dataset.member ?? ''),
  )
}

function warning(page: Page): Locator {
  return page.getByRole('alert').filter({ hasText: WARNING })
}

async function signIn(page: Page) {
  await page.goto('/login')
  const disclosure = page.getByText('Sign in with the admin password')
  await expect(disclosure).toBeVisible()
  if (!(await page.getByLabel('Username').isVisible())) {
    await disclosure.click()
  }
  await page.getByLabel('Username').fill('admin')
  await page.getByLabel('Password').fill(ADMIN_PASSWORD)
  await page.getByRole('button', { name: 'Sign in' }).click()
  await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible()
}

test('admin smoke: dashboard, precedence, setup, logout', async ({ page, baseURL }) => {
  // The UI must load everything from the server itself: no CDN or analytics.
  const origin = new URL(baseURL ?? 'http://127.0.0.1:18090').origin
  const thirdParty: string[] = []
  page.on('request', (request) => {
    const url = new URL(request.url())
    if (url.protocol.startsWith('http') && url.origin !== origin) thirdParty.push(request.url())
  })

  await signIn(page)

  // Overview: the bootstrapped crates-io, private and rust repos.
  await page.goto('/')
  await expect(page.getByTestId('inventory-summary')).toContainText('3 repositories')
  await expect(page.getByTestId('repo-labels')).toContainText('private')
  await expect(page.getByTestId('repo-labels')).toContainText('crates-io')
  await expect(page.getByTestId('repo-labels')).toContainText('rust')

  // Move crates-io above private with the move button, which warns, then save.
  await page.goto('/repos/rust')
  await expect.poll(() => memberOrder(page)).toEqual(['private', 'crates-io'])
  await page.getByRole('button', { name: 'Move crates-io up' }).click()
  await expect(warning(page)).toBeVisible()
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()
  await page.reload()
  await expect.poll(() => memberOrder(page)).toEqual(['crates-io', 'private'])

  // Move private back up and save, which restores private, crates-io.
  await page.getByRole('button', { name: 'Move private up' }).click()
  await expect(warning(page)).toHaveCount(0)
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()
  await page.reload()
  await expect.poll(() => memberOrder(page)).toEqual(['private', 'crates-io'])

  // Drag crates-io above private. The warning must appear before any save.
  // Reset then discards the drag.
  await page
    .locator('li[data-member="crates-io"] [data-handle]')
    .dragTo(page.locator('li[data-member="private"]'), { targetPosition: { x: 40, y: 4 } })
  await expect(warning(page)).toBeVisible()
  await expect.poll(() => memberOrder(page)).toEqual(['crates-io', 'private'])
  await page.getByRole('button', { name: 'Reset', exact: true }).click()
  await expect(warning(page)).toHaveCount(0)
  await expect.poll(() => memberOrder(page)).toEqual(['private', 'crates-io'])

  // Setup: the generated cargo config names the curator replacement.
  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: 'Cargo setup' }).click()
  await expect(page.locator('pre code').filter({ hasText: 'replace-with = "curator"' })).toBeVisible()

  // Logout: the protected route sends the user back to the login page.
  await page.getByRole('button', { name: 'Logout' }).click()
  await expect(page).toHaveURL(/\/login/)
  await page.goto('/repos')
  await expect(page).toHaveURL(/\/login/)

  expect(thirdParty).toEqual([])
})

test('github sign-in', async ({ page, baseURL }) => {
  const curatorOrigin = new URL(baseURL ?? 'http://127.0.0.1:18090').origin
  const githubWebOrigin = new URL(
    process.env.CURATOR_E2E_GITHUB_WEB ?? 'http://localhost:18091',
  ).origin
  expect(new URL(curatorOrigin).hostname).not.toBe(new URL(githubWebOrigin).hostname)

  await page.goto('/login')

  const authorizePromise = page.waitForRequest((request) =>
    request.url().startsWith(`${githubWebOrigin}/login/oauth/authorize`),
  )
  const callbackPromise = page.waitForResponse((response) => {
    const url = new URL(response.url())
    return url.origin === curatorOrigin && url.pathname === '/api/v1/auth/github/callback'
  })
  const rootNavPromise = page.waitForRequest(
    (request) =>
      request.isNavigationRequest() &&
      new URL(request.url()).origin === curatorOrigin &&
      new URL(request.url()).pathname === '/',
  )
  const firstMePromise = page.waitForResponse((response) => {
    const url = new URL(response.url())
    return url.origin === curatorOrigin && url.pathname === '/api/v1/auth/me'
  })

  await page.getByRole('link', { name: 'Sign in with GitHub' }).click()

  const authorizeRequest = await authorizePromise
  expect(new URL(authorizeRequest.url()).origin).toBe(githubWebOrigin)

  const callbackResponse = await callbackPromise
  expect(callbackResponse.status()).toBe(200)
  expect(callbackResponse.headers()['content-type']).toContain('text/html')
  expect(callbackResponse.headers()['content-security-policy']).toBe("default-src 'none'")
  expect(callbackResponse.headers()['location']).toBeUndefined()
  // The <meta http-equiv="refresh"> tag content is asserted in crates/server/tests/github_auth.rs:673.
  expect(callbackResponse.headers()['refresh']).toBeUndefined()
  expect(callbackResponse.request().redirectedTo()).toBeNull()

  const rootNavRequest = await rootNavPromise
  expect(rootNavRequest.redirectedFrom()).toBeNull()

  // The very first overview load after the callback must be authenticated.
  const firstMeResponse = await firstMePromise
  expect(firstMeResponse.status()).toBe(200)
  await expect(page).toHaveURL('/')
  await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible()
  await expect(page.getByTestId('identity-badge')).toContainText('stub-owner')
  await expect(page.getByTestId('identity-badge')).toContainText('owner')
  await expect(page.getByTestId('inventory-summary')).toContainText('3 repositories')

  // Reload to prove the session cookie persists across reloads.
  await page.reload()
  await expect(page).toHaveURL('/')
  await expect(page.getByTestId('identity-badge')).toContainText('stub-owner')
  await expect(page.getByTestId('identity-badge')).toContainText('owner')
  await expect(page.getByTestId('inventory-summary')).toContainText('3 repositories')
})

test('responsive layout and dark gallery theme at 1440, 1280, and 390', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto('/login')
  await expect(page.locator('html')).toHaveClass(/dark/)
  const loginOverflow = await page.evaluate(
    () => document.documentElement.scrollWidth > window.innerWidth,
  )
  expect(loginOverflow).toBe(false)

  await signIn(page)

  for (const width of [1440, 1280, 390]) {
    await page.setViewportSize({ width, height: 844 })
    for (const path of ['/', '/repos', '/repos/rust', '/crates', '/tokens', '/audit', '/curation', '/setup', '/settings']) {
      await page.goto(path)
      await expect(page.locator('h1')).toBeVisible()
      const metrics = await page.evaluate(() => ({
        overflow: document.documentElement.scrollWidth > window.innerWidth,
        h1Size: getComputedStyle(document.querySelector('h1')!).fontSize,
        bodyBg: getComputedStyle(document.body).backgroundColor,
      }))
      expect(metrics.overflow, `${path} overflow at ${width}px`).toBe(false)
      expect(metrics.h1Size, `${path} h1 size at ${width}px`).toBe('22px')
      expect(metrics.bodyBg).toBe('rgb(23, 33, 46)')
    }
  }

  // Mobile nav collapses under 768px and opens via menu button.
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto('/')
  const menuBtn = page.getByRole('button', { name: 'Toggle navigation menu' })
  await expect(menuBtn).toBeVisible()
  await menuBtn.click()
  await expect(page.getByRole('navigation', { name: 'Mobile navigation' })).toBeVisible()
})
