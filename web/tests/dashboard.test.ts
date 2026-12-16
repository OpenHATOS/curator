import { describe, it, expect, vi } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import DashboardPage from '~/pages/index.vue'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

describe('dashboard', () => {
  it('dashboard_shows_counts_upstream_health_and_audit', async () => {
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
    registerEndpoint('/api/v1/admin/stats', () => ({
      repos: 3,
      crates: 12,
      versions: 40,
      cached_blobs: 7,
      blob_bytes: 1536,
      upstreams: [
        {
          repo: 'crates-io',
          ok: false,
          last_error: 'connection refused',
          last_checked_at: '2026-12-15T11:00:00Z',
        },
      ],
    }))
    registerEndpoint('/api/v1/admin/audit', () => ({
      items: [
        {
          id: 1,
          at: '2026-12-15T11:30:00Z',
          actor: 'admin',
          action: 'repo.create',
          target: 'private',
          details: {},
        },
      ],
      total: 1,
    }))

    const wrapper = await mountSuspended(DashboardPage)

    await vi.waitFor(() => expect(wrapper.text()).toContain('connection refused'))
    expect(wrapper.text()).toContain('1.5 KiB')
    expect(wrapper.text()).toContain('crates-io')
    expect(wrapper.text()).toContain('repo.create')
  })
})
