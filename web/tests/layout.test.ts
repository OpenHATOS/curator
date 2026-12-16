import { describe, it, expect, vi, beforeEach } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import { setResponseStatus } from 'h3'
import DefaultLayout from '~/layouts/default.vue'
import { ApiError } from '~/composables/useApi'

const { navigateTo, toastError } = vi.hoisted(() => ({
  navigateTo: vi.fn(),
  toastError: vi.fn(),
}))
mockNuxtImport('navigateTo', () => navigateTo)
mockNuxtImport('useToastError', () => () => toastError)

async function clickLogout() {
  registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
  const wrapper = await mountSuspended(DefaultLayout, {
    slots: { default: () => 'page body' },
  })
  const logout = wrapper.findAll('button').find((button) => button.text() === 'Logout')
  expect(logout).toBeDefined()
  await logout!.trigger('click')
  return wrapper
}

describe('default layout logout', () => {
  beforeEach(() => {
    navigateTo.mockClear()
    toastError.mockClear()
  })

  it('logout_success_goes_to_login', async () => {
    registerEndpoint('/api/v1/auth/logout', { method: 'POST', handler: () => ({}) })

    await clickLogout()

    await vi.waitFor(() => expect(navigateTo).toHaveBeenCalledWith('/login'))
    expect(toastError).not.toHaveBeenCalled()
  })

  it('logout_failure_shows_error_and_stays', async () => {
    registerEndpoint('/api/v1/auth/logout', (event) => {
      setResponseStatus(event, 500)
      return { errors: [{ detail: 'database is down' }] }
    })

    await clickLogout()

    await vi.waitFor(() => expect(toastError).toHaveBeenCalledTimes(1))
    expect(toastError.mock.calls[0][0]).toBeInstanceOf(ApiError)
    expect(toastError.mock.calls[0][0]).toMatchObject({ status: 500, detail: 'database is down' })
    expect(navigateTo).not.toHaveBeenCalled()
  })

  it('logout_401_goes_to_login_without_error', async () => {
    registerEndpoint('/api/v1/auth/logout', (event) => {
      setResponseStatus(event, 401)
      return { errors: [{ detail: 'Unauthorized' }] }
    })

    await clickLogout()

    await vi.waitFor(() => expect(navigateTo).toHaveBeenCalled())
    expect(navigateTo.mock.calls).toEqual([['/login']])
    expect(toastError).not.toHaveBeenCalled()
  })
})
