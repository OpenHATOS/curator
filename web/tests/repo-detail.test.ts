import { describe, it, expect, vi } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import { readBody, setResponseStatus } from 'h3'
import RepoDetailPage from '~/pages/repos/[name]/index.vue'
import type { Repo } from '~/types'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

const created = '2026-01-01T00:00:00Z'
const allRepos: Repo[] = [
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

function virtualRepo(name: string, members: string[]): Repo {
  return {
    name,
    kind: 'virtual',
    members,
    created_at: created,
    virtual: { default_publish_target: 'private' },
  }
}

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
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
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
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
    registerEndpoint('/api/v1/admin/repos/rust', () => virtualRepo('rust', ['private', 'crates-io']))
    registerEndpoint('/api/v1/admin/repos', () => allRepos)

    const wrapper = await mountSuspended(RepoDetailPage, { route: '/repos/rust' })

    await vi.waitFor(() => expect(wrapper.text()).toContain('Members, in order'))
    const names = wrapper.findAll('li[data-member]').map((row) => row.attributes('data-member'))
    expect(names).toEqual(['private', 'crates-io'])
    expect(wrapper.text()).not.toContain('Browse crates')
    expect(wrapper.text()).toContain('Delete repository')
  })

  it('publish_target_none_sends_null', async () => {
    let patched: unknown
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
    registerEndpoint('/api/v1/admin/repos/rust', () => virtualRepo('rust', ['private', 'crates-io']))
    registerEndpoint('/api/v1/admin/repos', () => allRepos)
    registerEndpoint('/api/v1/admin/repos/rust', {
      method: 'PATCH',
      handler: async (event) => {
        patched = await readBody(event)
        return { ...virtualRepo('rust', ['private', 'crates-io']), virtual: {} }
      },
    })

    const wrapper = await mountSuspended(RepoDetailPage, { route: '/repos/rust' })
    await vi.waitFor(() => expect(wrapper.find('select[name="default_publish_target"]').exists()).toBe(true))

    await wrapper.get('select[name="default_publish_target"]').setValue('')

    await vi.waitFor(() =>
      expect(patched).toEqual({ virtual: { default_publish_target: null } }),
    )
  })

  it('delete_repo_requires_typed_name', async () => {
    const deletes: string[] = []
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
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
    registerEndpoint('/api/v1/admin/repos/crates-io', {
      method: 'DELETE',
      handler: (event) => {
        deletes.push('DELETE')
        setResponseStatus(event, 204)
        return null
      },
    })

    const wrapper = await mountSuspended(RepoDetailPage, { route: '/repos/crates-io' })
    await vi.waitFor(() => expect(wrapper.text()).toContain('Healthy'))

    const dialogButton = (label: string) =>
      [...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')].find(
        (item) => item.textContent?.trim() === label,
      )
    const openDelete = async () => {
      wrapper.findAll('button').find((item) => item.text() === 'Delete repository')!.trigger('click')
      await vi.waitFor(() => expect(document.querySelector('[role="dialog"]')).not.toBeNull())
    }

    await openDelete()
    dialogButton('Cancel')!.click()
    await new Promise((resolve) => setTimeout(resolve, 50))
    expect(deletes).toEqual([])

    await openDelete()
    const input = document.querySelector<HTMLInputElement>('[role="dialog"] input')!
    input.value = 'crates'
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await vi.waitFor(() => expect(dialogButton('Delete repository')!.disabled).toBe(true))
    expect(deletes).toEqual([])

    input.value = 'crates-io'
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await vi.waitFor(() => expect(dialogButton('Delete repository')!.disabled).toBe(false))
    dialogButton('Delete repository')!.click()

    await vi.waitFor(() => expect(deletes).toEqual(['DELETE']))
    await vi.waitFor(() => expect(navigateTo).toHaveBeenCalledWith('/repos'))
  })

  it('reloads_when_route_param_changes', async () => {
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
    registerEndpoint('/api/v1/admin/repos', () => allRepos)
    registerEndpoint('/api/v1/admin/repos/rust', () => virtualRepo('rust', ['private', 'crates-io']))
    registerEndpoint('/api/v1/admin/repos/rust-alt', () => virtualRepo('rust-alt', ['crates-io']))

    const router = useRouter()
    const wrapper = await mountSuspended(RepoDetailPage, { route: '/repos/rust' })
    await vi.waitFor(() => expect(wrapper.get('h1').text()).toBe('rust'))

    await router.push('/repos/rust-alt')

    await vi.waitFor(() => expect(wrapper.get('h1').text()).toBe('rust-alt'))
    expect(wrapper.findAll('li[data-member]').map((row) => row.attributes('data-member'))).toEqual([
      'crates-io',
    ])
  })
})
