import { describe, it, expect, vi, beforeEach } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import { readBody, setResponseStatus } from 'h3'
import LoginPage from '~/pages/login.vue'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

const GITHUB_HREF = '/api/v1/auth/github/start'

function registerMethods(github: boolean, password: boolean) {
  registerEndpoint('/api/v1/auth/methods', () => ({ github, password }))
}

async function signIn(route: string, password = 'dev') {
  registerMethods(false, true)
  const wrapper = await mountSuspended(LoginPage, { route })
  await vi.waitFor(() => expect(wrapper.find('input[name="password"]').exists()).toBe(true))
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

  it('shows_github_button_when_enabled', async () => {
    registerMethods(true, true)

    const wrapper = await mountSuspended(LoginPage, { route: '/login?next=/repos' })

    await vi.waitFor(() => expect(wrapper.text()).toContain('Sign in with GitHub'))
    const link = wrapper.get(`a[href^="${GITHUB_HREF}"]`)
    expect(link.attributes('href')).toBe(`${GITHUB_HREF}?next=%2Frepos`)
    expect(wrapper.text()).toContain('Sign in with the admin password')
  })

  it('github_link_carries_only_a_safe_next', async () => {
    registerMethods(true, false)

    const wrapper = await mountSuspended(LoginPage, {
      route: '/login?next=https://evil.example/steal',
    })

    await vi.waitFor(() => expect(wrapper.find(`a[href^="${GITHUB_HREF}"]`).exists()).toBe(true))
    expect(wrapper.get(`a[href^="${GITHUB_HREF}"]`).attributes('href')).toBe(
      `${GITHUB_HREF}?next=%2F`,
    )
  })

  it('hides_password_form_when_disabled', async () => {
    registerMethods(true, false)

    const wrapper = await mountSuspended(LoginPage, { route: '/login' })

    await vi.waitFor(() => expect(wrapper.text()).toContain('Sign in with GitHub'))
    expect(wrapper.find('input[name="password"]').exists()).toBe(false)
    expect(wrapper.text()).not.toContain('Sign in with the admin password')
  })

  it('password_form_sits_behind_a_disclosure', async () => {
    registerMethods(true, true)

    const wrapper = await mountSuspended(LoginPage, { route: '/login' })

    await vi.waitFor(() => expect(wrapper.find('details').exists()).toBe(true))
    const disclosure = wrapper.get('details')
    expect(disclosure.get('summary').text()).toBe('Sign in with the admin password')
    expect(disclosure.attributes('open')).toBeUndefined()
  })

  it('password_form_renders_directly_without_disclosure_when_github_is_disabled', async () => {
    registerMethods(false, true)

    const wrapper = await mountSuspended(LoginPage, { route: '/login' })

    await vi.waitFor(() => expect(wrapper.find('input[name="password"]').exists()).toBe(true))
    expect(wrapper.find('details').exists()).toBe(false)
    expect(wrapper.text()).not.toContain('Sign in with the admin password')
  })

  it('expired_reason_message', async () => {
    registerMethods(false, true)

    const wrapper = await mountSuspended(LoginPage, {
      route: '/login?reason=expired&next=/repos',
    })

    await vi.waitFor(() =>
      expect(wrapper.text()).toContain('Your session ended. Sign in again.'),
    )
  })

  it('no_message_without_expired_reason', async () => {
    registerMethods(false, true)

    const wrapper = await mountSuspended(LoginPage, { route: '/login?next=/repos' })

    await vi.waitFor(() => expect(wrapper.find('input[name="password"]').exists()).toBe(true))
    expect(wrapper.text()).not.toContain('Your session ended.')
  })
})
