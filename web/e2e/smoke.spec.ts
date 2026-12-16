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
  await expect(page.getByRole('heading', { name: 'Dashboard' })).toBeVisible()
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

  // Dashboard: the bootstrapped crates-io, private and rust repos.
  await page.goto('/')
  await expect(
    page.getByText('Repositories', { exact: true }).locator('xpath=following-sibling::p[1]'),
  ).toHaveText('3')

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
  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: 'Setup' }).click()
  await expect(page.locator('pre code').filter({ hasText: 'replace-with = "curator"' })).toBeVisible()

  // Logout: the protected route sends the user back to the login page.
  await page.getByRole('button', { name: 'Logout' }).click()
  await expect(page).toHaveURL(/\/login/)
  await page.goto('/repos')
  await expect(page).toHaveURL(/\/login/)

  expect(thirdParty).toEqual([])
})

test('github sign-in', async ({ page }) => {
  await page.goto('/login')
  await page.getByRole('link', { name: 'Sign in with GitHub' }).click()

  await expect(page.getByRole('heading', { name: 'Dashboard' })).toBeVisible()
  await expect(page.getByText('Signed in as stub-owner', { exact: true })).toBeVisible()
  await expect(page.getByText('Role: owner', { exact: true })).toBeVisible()

  // Reload to prove the session cookie survived the cross-site callback.
  await page.reload()
  await expect(page).toHaveURL('/')
  await expect(page.getByText('Signed in as stub-owner', { exact: true })).toBeVisible()
  await expect(
    page.getByText('Repositories', { exact: true }).locator('xpath=following-sibling::p[1]'),
  ).toHaveText('3')
})
