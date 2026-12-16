import { describe, it, expect, vi } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import RepoDetailPage from '~/pages/repos/[name]/index.vue'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

const stats = {
  repos: 3,
  crates: 0,
  versions: 0,
  cached_blobs: 0,
  blob_bytes: 0,
  upstreams: [{ repo: 'crates-io', ok: true, last_checked_at: '2026-12-15T11:00:00Z' }],
}

describe('repo detail page', () => {
  it('remote_repo_shows_settings_health_and_browse_link', async () => {
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin' }))
    registerEndpoint('/api/v1/admin/repos/crates-io', () => ({
      name: 'crates-io',
      kind: 'remote',
      members: [],
      created_at: '2026-01-01T00:00:00Z',
      remote: {
        upstream_index_url: 'https://index.crates.io/',
        metadata_ttl_secs: 600,
        negative_ttl_secs: 300,
        mirror_upstream_yanks: true,
      },
    }))
    registerEndpoint('/api/v1/admin/stats', () => stats)

    const wrapper = await mountSuspended(RepoDetailPage, { route: '/repos/crates-io' })

    await vi.waitFor(() => expect(wrapper.text()).toContain('Healthy'))
    expect(wrapper.text()).toContain('Save changes')
    expect(wrapper.get('input[name="upstream_index_url"]').element).toHaveProperty(
      'value',
      'https://index.crates.io/',
    )
    expect(wrapper.get('a[href="/crates?repo=crates-io"]').text()).toContain('Browse crates')
    expect(wrapper.text()).toContain('Delete repository')
  })

  it('virtual_repo_lists_members_without_browse_link', async () => {
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin' }))
    registerEndpoint('/api/v1/admin/repos/rust', () => ({
      name: 'rust',
      kind: 'virtual',
      members: ['private', 'crates-io'],
      created_at: '2026-01-01T00:00:00Z',
      virtual: { default_publish_target: 'private' },
    }))

    const wrapper = await mountSuspended(RepoDetailPage, { route: '/repos/rust' })

    await vi.waitFor(() => expect(wrapper.text()).toContain('Members, in order'))
    const items = wrapper.findAll('ol li').map((item) => item.text())
    expect(items).toEqual(['private', 'crates-io'])
    expect(wrapper.text()).not.toContain('Browse crates')
    expect(wrapper.text()).toContain('Delete repository')
  })
})
