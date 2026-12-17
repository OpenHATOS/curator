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

  it('shows_live_state_lines_and_precedence_order', async () => {
    const created = '2026-01-01T00:00:00Z'
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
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
    registerEndpoint('/api/v1/admin/stats', () => ({
      repos: 3,
      crates: 4,
      versions: 5,
      cached_blobs: 2,
      blob_bytes: 512,
      upstreams: [{ repo: 'crates-io', ok: true, last_checked_at: '2026-12-15T11:00:00Z' }],
    }))
    registerEndpoint('/api/v1/admin/crates', () => ({ items: [], total: 4 }))
    registerEndpoint('/api/v1/admin/audit', () => ({
      items: [
        {
          id: 1,
          at: '2026-12-15T11:45:00Z',
          actor: 'admin',
          action: 'crate.publish',
          target: 'private/hatos-proto/0.7.1',
          details: {},
        },
      ],
      total: 1,
    }))

    const wrapper = await mountSuspended(ReposPage, { route: '/repos' })

    await vi.waitFor(() => expect(wrapper.text()).toContain('4 crates · last publish'))
    expect(wrapper.text()).toContain('Serves first: private')
    expect(wrapper.text()).not.toContain('Remote cache · index.crates.io')
    expect(wrapper.text()).toContain('On loan from index.crates.io')
    expect(wrapper.text()).not.toContain('Created ')
    const hrefs = wrapper
      .findAll('a')
      .map((link) => link.attributes('href'))
      .filter((href) => href?.startsWith('/repos/'))
    expect(hrefs).toEqual(['/repos/new', '/repos/private', '/repos/crates-io', '/repos/rust'])
  })
})
