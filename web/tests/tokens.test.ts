import { describe, it, expect, afterEach, vi } from 'vitest'
import { nextTick } from 'vue'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import { readBody } from 'h3'
import TokensPage from '~/pages/tokens.vue'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

const info = {
  id: 7,
  name: 'ci',
  scopes: ['read'],
  created_at: '2026-12-01T00:00:00Z',
  last_used_at: null,
  expires_at: null,
}
const secret = 'cur_secret_value_123'

const mounted: { unmount: () => void }[] = []

function dialog(): HTMLElement {
  const found = document.querySelector<HTMLElement>('[role="dialog"]')
  if (!found) throw new Error('no dialog rendered')
  return found
}

function button(label: string): HTMLButtonElement | undefined {
  return [...dialog().querySelectorAll<HTMLButtonElement>('button')].find(
    (item) => item.textContent?.trim() === label,
  )
}

function fill(selector: string, value: string) {
  const input = dialog().querySelector<HTMLInputElement>(selector) as HTMLInputElement
  input.value = value
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

async function mountTokens(sent: unknown[], path = '/tokens') {
  registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
  registerEndpoint('/api/v1/admin/tokens', () => [])
  registerEndpoint('/api/v1/admin/tokens', {
    method: 'POST',
    handler: async (event) => {
      sent.push(await readBody(event))
      return { info, token: secret }
    },
  })
  const wrapper = await mountSuspended(TokensPage, { route: path })
  mounted.push(wrapper)
  await vi.waitFor(() => expect(wrapper.text()).toContain('No tokens yet'))
  return wrapper
}

async function openCreate(sent: unknown[]) {
  const wrapper = await mountTokens(sent)
  const newToken = wrapper.findAll('button').find((item) => item.text() === 'New token')
  await newToken?.trigger('click')
  await vi.waitFor(() => expect(document.querySelector('[role="dialog"]')).not.toBeNull())
  return wrapper
}

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

afterEach(() => {
  for (const wrapper of mounted.splice(0)) wrapper.unmount()
})

describe('tokens page', () => {
  it('token_shown_once', async () => {
    await openCreate([])

    fill('input[name="name"]', 'ci')
    await nextTick()
    await button('Create token')?.click()

    await vi.waitFor(() => expect(dialog().textContent).toContain(secret))
    expect(dialog().textContent).toContain("This token won't be shown again.")

    await button('Done')?.click()

    await vi.waitFor(() => expect(document.body.textContent).not.toContain(secret))
  })

  it('tokens_show_created_by', async () => {
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
    registerEndpoint('/api/v1/admin/tokens', () => [
      { ...info, created_by: 'octocat' },
      { ...info, id: 8, name: 'legacy', created_by: null },
    ])
    const wrapper = await mountSuspended(TokensPage, { route: '/tokens' })
    mounted.push(wrapper)

    await vi.waitFor(() => expect(wrapper.text()).toContain('legacy'))
    const headers = wrapper.findAll('th').map((header) => header.text())
    expect(headers).toContain('Created by')
    const rows = wrapper.findAll('tbody tr')
    expect(rows[0].findAll('td')[2].text()).toBe('octocat')
    expect(rows[1].findAll('td')[2].text()).toBe('—')
  })

  it('create_preset_from_query', async () => {
    await mountTokens([], '/tokens?create=read')

    await vi.waitFor(() => expect(document.querySelector('[role="dialog"]')).not.toBeNull())
    const selected = [...dialog().querySelectorAll<HTMLOptionElement>('select[name="scopes"] option')]
      .filter((option) => option.selected)
      .map((option) => option.value)
    expect(selected).toEqual(['read'])
  })

  it('create_sends_end_of_day_utc_expiry', async () => {
    const sent: { name: string; scopes: string[]; expires_at?: string }[] = []
    await openCreate(sent)

    fill('input[name="name"]', 'ci')
    fill('input[name="expires"]', '2027-03-31')
    await nextTick()
    await button('Create token')?.click()

    await vi.waitFor(() => expect(sent).toHaveLength(1))
    expect(sent[0]).toEqual({
      name: 'ci',
      scopes: ['read'],
      expires_at: '2027-03-31T23:59:59Z',
    })
  })

  it('revoke_sends_nothing_until_the_name_is_typed_and_cancel_sends_nothing', async () => {
    const deletes: string[] = []
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
    registerEndpoint('/api/v1/admin/tokens', () => [info])
    registerEndpoint('/api/v1/admin/tokens/7', {
      method: 'DELETE',
      handler: (event) => {
        deletes.push('DELETE')
        setResponseStatus(event, 204)
        return null
      },
    })
    const wrapper = await mountSuspended(TokensPage, { route: '/tokens' })
    mounted.push(wrapper)
    await vi.waitFor(() => expect(wrapper.text()).toContain('ci'))

    wrapper.get('button[aria-label="Revoke ci"]').trigger('click')
    await vi.waitFor(() => expect(document.querySelector('[role="dialog"]')).not.toBeNull())
    expect(deletes).toEqual([])

    await button('Cancel')?.click()
    await pause(50)
    expect(deletes).toEqual([])

    wrapper.get('button[aria-label="Revoke ci"]').trigger('click')
    await vi.waitFor(() => expect(document.querySelector('[role="dialog"]')).not.toBeNull())
    fill('input[name="confirm"]', 'c')
    await pause(10)
    expect(button('Revoke token')?.disabled).toBe(true)
    await button('Revoke token')?.click()
    await pause(50)
    expect(deletes).toEqual([])

    fill('input[name="confirm"]', 'ci')
    await vi.waitFor(() => expect(button('Revoke token')?.disabled).toBe(false))
    await button('Revoke token')?.click()
    await vi.waitFor(() => expect(deletes).toEqual(['DELETE']))
  })

  it('modal_cannot_close_while_the_create_request_is_pending', async () => {
    let finishCreate: () => void = () => {}
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
    registerEndpoint('/api/v1/admin/tokens', () => [])
    registerEndpoint('/api/v1/admin/tokens', {
      method: 'POST',
      handler: async () => {
        await new Promise<void>((resolve) => (finishCreate = resolve))
        return { info, token: secret }
      },
    })
    const wrapper = await mountSuspended(TokensPage, { route: '/tokens' })
    mounted.push(wrapper)
    await vi.waitFor(() => expect(wrapper.text()).toContain('No tokens yet'))
    wrapper.findAll('button').find((item) => item.text() === 'New token')?.trigger('click')
    await vi.waitFor(() => expect(document.querySelector('[role="dialog"]')).not.toBeNull())

    fill('input[name="name"]', 'ci')
    await nextTick()
    await button('Create token')?.click()
    await pause(10)

    expect(button('Cancel')?.disabled).toBe(true)
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    await pause(50)
    expect(document.querySelector('[role="dialog"]')).not.toBeNull()
    expect(dialog().querySelector('input[name="name"]')).not.toBeNull()

    finishCreate()
    await vi.waitFor(() => expect(dialog().textContent).toContain(secret))
  })
})
