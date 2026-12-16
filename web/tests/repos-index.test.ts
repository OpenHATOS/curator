import { describe, it, expect, vi } from 'vitest'
import { registerEndpoint, mountSuspended } from '@nuxt/test-utils/runtime'
import { setResponseStatus } from 'h3'
import ReposPage from '~/pages/repos/index.vue'

describe('repositories list', () => {
  it('shows_an_error_line_when_the_load_fails', async () => {
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
    registerEndpoint('/api/v1/admin/repos', (event) => {
      setResponseStatus(event, 500)
      return { errors: [{ detail: 'database unavailable' }] }
    })

    const wrapper = await mountSuspended(ReposPage, { route: '/repos' })

    await vi.waitFor(() => expect(wrapper.text()).toContain('The repositories could not be loaded.'))
    expect(wrapper.text()).not.toContain('No repositories yet.')
  })
})
