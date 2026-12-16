import { describe, it, expect, vi, beforeEach } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import { readBody, setResponseStatus } from 'h3'
import LoginPage from '~/pages/login.vue'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

async function signIn(route: string, password = 'dev') {
  const wrapper = await mountSuspended(LoginPage, { route })
  await wrapper.get('input[name="username"]').setValue('admin')
  await wrapper.get('input[name="password"]').setValue(password)
  await wrapper.get('form').trigger('submit')
  return wrapper
}

describe('login page', () => {
  beforeEach(() => {
    navigateTo.mockClear()
  })

  it('login_submits_and_redirects_to_next', async () => {
    let sent: unknown
    registerEndpoint('/api/v1/auth/login', {
      method: 'POST',
      handler: async (event) => {
        sent = await readBody(event)
        return { username: 'admin' }
      },
    })

    await signIn('/login?next=/repos')

    await vi.waitFor(() => expect(navigateTo).toHaveBeenCalledWith('/repos'))
    expect(sent).toEqual({ username: 'admin', password: 'dev' })
  })

  it('login_rejects_external_next', async () => {
    registerEndpoint('/api/v1/auth/login', {
      method: 'POST',
      handler: () => ({ username: 'admin' }),
    })

    await signIn('/login?next=https://evil.example/steal')

    await vi.waitFor(() => expect(navigateTo).toHaveBeenCalledWith('/'))
    expect(navigateTo).not.toHaveBeenCalledWith(expect.stringContaining('evil.example'))
  })

  it('login_401_shows_invalid_credentials_and_stays', async () => {
    registerEndpoint('/api/v1/auth/login', {
      method: 'POST',
      handler: (event) => {
        setResponseStatus(event, 401)
        return { errors: [{ detail: 'Unauthorized' }] }
      },
    })

    const wrapper = await signIn('/login?next=/repos', 'wrong')

    await vi.waitFor(() => expect(wrapper.text()).toContain('Invalid username or password'))
    expect(navigateTo).not.toHaveBeenCalled()
  })
})
