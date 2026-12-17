import { describe, it, expect, vi } from 'vitest'
import { registerEndpoint, mountSuspended } from '@nuxt/test-utils/runtime'
import { getQuery, setResponseStatus } from 'h3'
import CrateBrowser from '~/pages/crates/index.vue'
import type { Repo } from '~/types'

const created = '2026-01-01T00:00:00Z'
const repos: Repo[] = [
  { name: 'private', kind: 'local', members: [], created_at: created },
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
]

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

function registerBrowserEndpoints(queries: Record<string, string>[]) {
  registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
  registerEndpoint('/api/v1/admin/repos', () => repos)
  registerEndpoint('/api/v1/admin/crates', (event) => {
    queries.push(getQuery(event) as Record<string, string>)
    return {
      items: [{ repo: 'private', name: 'serde', latest: '1.0.0', versions: 2 }],
      total: 1,
    }
  })
}

describe('crate browser', () => {
  it('reads_initial_repo_query', async () => {
    const queries: Record<string, string>[] = []
    registerBrowserEndpoints(queries)

    const wrapper = await mountSuspended(CrateBrowser, { route: '/crates?repo=private' })

    await vi.waitFor(() => expect(wrapper.text()).toContain('serde'))
    expect(queries[0]).toMatchObject({ repo: 'private' })
    expect((wrapper.get('select[name="repo"]').element as HTMLSelectElement).value).toBe('private')
  })

  it('search_is_debounced_and_kept_in_the_url', async () => {
    const queries: Record<string, string>[] = []
    registerBrowserEndpoints(queries)

    const wrapper = await mountSuspended(CrateBrowser, { route: '/crates' })
    await vi.waitFor(() => expect(wrapper.text()).toContain('serde'))
    const before = queries.length

    await wrapper.get('input[name="q"]').setValue('ser')
    await pause(100)
    expect(queries.length).toBe(before)

    await vi.waitFor(() => expect(queries.at(-1)).toMatchObject({ q: 'ser' }))
    await vi.waitFor(() => expect(useRouter().currentRoute.value.query).toMatchObject({ q: 'ser' }))
  })

  it('shows_an_error_line_when_the_load_fails', async () => {
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
    registerEndpoint('/api/v1/admin/repos', () => repos)
    registerEndpoint('/api/v1/admin/crates', (event) => {
      setResponseStatus(event, 500)
      return { errors: [{ detail: 'database unavailable' }] }
    })

    const wrapper = await mountSuspended(CrateBrowser, { route: '/crates' })

    await vi.waitFor(() => expect(wrapper.text()).toContain('The crates could not be loaded.'))
    expect(wrapper.text()).not.toContain('No crates match.')
  })
})
