import { describe, it, expect, vi } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import DashboardPage from '~/pages/index.vue'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

const created = '2026-01-01T00:00:00Z'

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
    registerEndpoint('/api/v1/admin/repos', () => [
      {
        name: 'crates-io',
        kind: 'remote',
        members: [],
        created_at: created,
        remote: {
          upstream_index_url: 'https://index.crates.io/',
          metadata_ttl_secs: 600,
          negative_ttl_secs: 300,
          mirror_upstream_yanks: true,
        },
      },
      { name: 'private', kind: 'local', members: [], created_at: created },
      {
        name: 'rust',
        kind: 'virtual',
        members: ['private', 'crates-io'],
        created_at: created,
        virtual: { default_publish_target: 'private' },
      },
    ])
    registerEndpoint('/api/v1/admin/crates', () => ({
      items: [
        { repo: 'crates-io', name: 'serde', latest: '1.0.230', versions: 14 },
        { repo: 'private', name: 'hatos-proto', latest: '0.7.1', versions: 6 },
      ],
      total: 2,
    }))
    registerEndpoint('/api/v1/admin/audit', () => ({
      items: [
        {
          id: 2,
          at: '2026-12-15T11:45:00Z',
          actor: 'admin',
          action: 'crate.publish',
          target: 'private/hatos-proto/0.7.1',
          details: {},
        },
        {
          id: 1,
          at: '2026-12-15T11:30:00Z',
          actor: 'admin',
          action: 'repo.create',
          target: 'private',
          details: {},
        },
      ],
      total: 2,
    }))

    const wrapper = await mountSuspended(DashboardPage)

    await vi.waitFor(() => expect(wrapper.text()).toContain('connection refused'))
    expect(wrapper.text()).toContain('crates-io is unreachable: serving from cache.')
    expect(wrapper.text()).toContain('1.5 KiB')
    expect(wrapper.text()).toContain('Permanent collection · private')
    expect(wrapper.text()).toContain('2 crates · last publish')
    expect(wrapper.text()).toContain('On loan from index.crates.io')
    expect(wrapper.text()).not.toContain('Remote cache · index.crates.io')
    expect(wrapper.text()).toContain('Serves first: private')
    expect(wrapper.text()).toContain('Hanging order: private → crates-io')
    const labels = wrapper.findAll('[data-testid="repo-labels"] a').map((link) => link.attributes('href'))
    expect(labels).toEqual(['/repos/private', '/repos/crates-io', '/repos/rust'])
    expect(wrapper.text()).toContain('serde')
    expect(wrapper.text()).toContain('hatos-proto')
    expect(wrapper.text()).toContain('repo.create')
  })
})
