import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import { setResponseStatus } from 'h3'
import type { VueWrapper } from '@vue/test-utils'
import DefaultLayout from '~/layouts/default.vue'
import DashboardPage from '~/pages/index.vue'
import SetupPage from '~/pages/setup.vue'
import ReposPage from '~/pages/repos/index.vue'
import RepoNewPage from '~/pages/repos/new.vue'
import RepoDetailPage from '~/pages/repos/[name]/index.vue'
import CratePage from '~/pages/crates/[repo]/[name].vue'
import TokensPage from '~/pages/tokens.vue'
import type { CrateDetail, Me, Repo } from '~/types'

const { navigateTo, toastError } = vi.hoisted(() => ({
  navigateTo: vi.fn(),
  toastError: vi.fn(),
}))
mockNuxtImport('navigateTo', () => navigateTo)
mockNuxtImport('useToastError', () => () => toastError)

const member: Me = { username: 'octocat', kind: 'github', role: 'member' }
const created = '2026-01-01T00:00:00Z'
const remoteSettings = {
  upstream_index_url: 'https://index.crates.io/',
  metadata_ttl_secs: 600,
  negative_ttl_secs: 300,
  mirror_upstream_yanks: true,
}
const localRepo: Repo = { name: 'private', kind: 'local', members: [], created_at: created }
const remoteRepo: Repo = {
  name: 'crates-io',
  kind: 'remote',
  members: [],
  created_at: created,
  remote: remoteSettings,
}
const virtualRepo: Repo = {
  name: 'rust',
  kind: 'virtual',
  members: ['private', 'crates-io'],
  created_at: created,
  virtual: { default_publish_target: 'private' },
}

const version = {
  version: '1.0.0',
  cksum: 'a'.repeat(64),
  yanked: false,
  upstream_yanked: false,
  yank_override: null,
  cached: true,
  fetched_at: '2026-12-15T10:00:00Z',
  published_at: null,
}

const mounted: { unmount: () => void }[] = []

beforeEach(() => {
  navigateTo.mockClear()
  toastError.mockClear()
  useState<Me | null>('me', () => null).value = null
  registerEndpoint('/api/v1/auth/me', () => member)
})

afterEach(() => {
  for (const wrapper of mounted.splice(0)) wrapper.unmount()
})

/** The cached user is set once /auth/me has answered. Write controls depend on it, so tests wait for it. */
async function waitForSignedIn() {
  const me = useState<Me | null>('me', () => null)
  await vi.waitFor(() => expect(me.value?.role).toBe('member'))
}

function buttonLabels(wrapper: VueWrapper) {
  return wrapper.findAll('button').map((button) => button.text())
}

describe('member view', () => {
  it('member_sees_no_write_controls', async () => {
    registerEndpoint('/api/v1/admin/repos/rust', () => virtualRepo)
    registerEndpoint('/api/v1/admin/repos', () => [localRepo, remoteRepo, virtualRepo])
    const wrapper = await mountSuspended(RepoDetailPage, { route: '/repos/rust' })
    mounted.push(wrapper)

    await vi.waitFor(() => expect(wrapper.text()).toContain('Members, in order'))
    await waitForSignedIn()

    // The order is still shown, read-only.
    expect(wrapper.findAll('li[data-member]').map((row) => row.attributes('data-member'))).toEqual([
      'private',
      'crates-io',
    ])
    expect(wrapper.find('[data-handle]').exists()).toBe(false)
    expect(wrapper.find('button[aria-label^="Move"]').exists()).toBe(false)
    expect(wrapper.find('button[aria-label^="Remove"]').exists()).toBe(false)
    expect(wrapper.find('select[name="add_member"]').exists()).toBe(false)
    expect(wrapper.find('select[name="default_publish_target"]').exists()).toBe(false)
    expect(buttonLabels(wrapper)).not.toContain('Save')
    expect(buttonLabels(wrapper)).not.toContain('Reset')
    expect(buttonLabels(wrapper)).not.toContain('Delete repository')
    expect(wrapper.text()).toContain('private')
  })

  it('member_sees_no_repo_settings_or_danger_zone', async () => {
    registerEndpoint('/api/v1/admin/repos/crates-io', () => remoteRepo)
    registerEndpoint('/api/v1/admin/stats', () => ({
      repos: 2,
      crates: 0,
      versions: 0,
      cached_blobs: 0,
      blob_bytes: 0,
      upstreams: [{ repo: 'crates-io', ok: true, last_checked_at: '2026-12-15T11:00:00Z' }],
    }))
    const wrapper = await mountSuspended(RepoDetailPage, { route: '/repos/crates-io' })
    mounted.push(wrapper)

    await vi.waitFor(() => expect(wrapper.text()).toContain('Upstream'))
    await waitForSignedIn()

    expect(wrapper.text()).not.toContain('Settings')
    expect(wrapper.text()).not.toContain('Danger zone')
    expect(buttonLabels(wrapper)).not.toContain('Delete repository')
    expect(buttonLabels(wrapper)).not.toContain('Save settings')
  })

  it('member_sees_no_crate_write_controls', async () => {
    registerEndpoint('/api/v1/admin/repos/crates-io', () => remoteRepo)
    registerEndpoint('/api/v1/admin/repos/crates-io/crates/serde', (): CrateDetail => ({
      repo: 'crates-io',
      name: 'serde',
      versions: [version],
      tombstone: false,
    }))
    const wrapper = await mountSuspended(CratePage, { route: '/crates/crates-io/serde' })
    mounted.push(wrapper)

    await vi.waitFor(() => expect(wrapper.text()).toContain('1.0.0'))
    await waitForSignedIn()

    expect(wrapper.text()).not.toContain('Override')
    expect(wrapper.find('button[aria-label^="Override"]').exists()).toBe(false)
  })

  it('member_crate_page_on_local_repo_has_no_delete_or_release', async () => {
    registerEndpoint('/api/v1/admin/repos/private', () => localRepo)
    registerEndpoint('/api/v1/admin/repos/private/crates/serde', (): CrateDetail => ({
      repo: 'private',
      name: 'serde',
      versions: [version],
      tombstone: false,
    }))
    const wrapper = await mountSuspended(CratePage, { route: '/crates/private/serde' })
    mounted.push(wrapper)

    await vi.waitFor(() => expect(wrapper.text()).toContain('1.0.0'))
    await waitForSignedIn()

    expect(wrapper.find('button[aria-label^="Delete version"]').exists()).toBe(false)
    expect(wrapper.text()).not.toContain('Release this name')
    expect(buttonLabels(wrapper)).not.toContain('Release name')
  })

  it('member_nav_hides_audit_and_settings', async () => {
    const wrapper = await mountSuspended(DefaultLayout, {
      slots: { default: () => 'page body' },
    })
    mounted.push(wrapper)

    await waitForSignedIn()
    await vi.waitFor(() => {
      const badge = wrapper.get('[data-testid="identity-badge"]').text()
      expect(badge).toContain('octocat')
      expect(badge).toContain('member')
    })

    const labels = wrapper.findAll('nav a').map((link) => link.text())
    expect(labels).toContain('Tokens')
    expect(labels).toContain('Repositories')
    expect(labels).not.toContain('Audit log')
    expect(labels).not.toContain('Settings')
  })

  it('member_token_scope_read_only', async () => {
    registerEndpoint('/api/v1/admin/tokens', () => [])
    const wrapper = await mountSuspended(TokensPage, { route: '/tokens?create=read' })
    mounted.push(wrapper)

    await vi.waitFor(() => expect(document.querySelector('[role="dialog"]')).not.toBeNull())
    await waitForSignedIn()
    const dialog = document.querySelector<HTMLElement>('[role="dialog"]') as HTMLElement
    await vi.waitFor(() => {
      const options = [...dialog.querySelectorAll<HTMLOptionElement>('select[name="scopes"] option')]
      expect(options.map((option) => option.value)).toEqual(['read'])
    })
  })

  it('member_dashboard_shows_stats_without_audit', async () => {
    const auditSpy = vi.fn()
    registerEndpoint('/api/v1/admin/stats', () => ({
      repos: 3,
      crates: 12,
      versions: 40,
      cached_blobs: 7,
      blob_bytes: 1536,
      upstreams: [
        {
          repo: 'crates-io',
          ok: true,
          last_checked_at: '2026-12-15T11:00:00Z',
        },
      ],
    }))
    registerEndpoint('/api/v1/admin/audit', (event) => {
      auditSpy()
      setResponseStatus(event, 403)
      return { errors: [{ detail: 'Forbidden' }] }
    })

    const wrapper = await mountSuspended(DashboardPage, { route: '/' })
    mounted.push(wrapper)

    await waitForSignedIn()
    await vi.waitFor(() => expect(wrapper.text()).toContain('1.5 KiB'))

    expect(wrapper.text()).toContain('crates-io')
    expect(wrapper.text()).not.toContain('Recent activity')
    expect(auditSpy).not.toHaveBeenCalled()
    expect(toastError).not.toHaveBeenCalled()
  })

  it('member_setup_page_works', async () => {
    const settingsSpy = vi.fn()
    registerEndpoint('/api/v1/admin/repos', () => [localRepo, virtualRepo])
    registerEndpoint('/api/v1/admin/settings', (event) => {
      settingsSpy()
      setResponseStatus(event, 403)
      return { errors: [{ detail: 'Forbidden' }] }
    })

    const wrapper = await mountSuspended(SetupPage, { route: '/setup' })
    mounted.push(wrapper)

    await waitForSignedIn()
    await vi.waitFor(() => expect(wrapper.text()).toContain('[registries.curator]'))

    expect(wrapper.text()).toContain(`index = "sparse+${window.location.origin}/r/rust/index/"`)
    expect(wrapper.text()).toContain('cargo login --registry curator <token>')
    expect(settingsSpy).not.toHaveBeenCalled()
    expect(toastError).not.toHaveBeenCalled()
  })

  it('member_sees_no_new_repository_button', async () => {
    registerEndpoint('/api/v1/admin/repos', () => [localRepo, virtualRepo])

    const wrapper = await mountSuspended(ReposPage, { route: '/repos' })
    mounted.push(wrapper)

    await waitForSignedIn()
    await vi.waitFor(() => expect(wrapper.text()).toContain('private'))

    expect(wrapper.text()).toContain('rust')
    expect(wrapper.text()).not.toContain('New repository')
    expect(wrapper.find('a[href="/repos/new"]').exists()).toBe(false)
  })

  it('member_cannot_open_new_repo_page', async () => {
    const wrapper = await mountSuspended(RepoNewPage, { route: '/repos/new' })
    mounted.push(wrapper)

    await waitForSignedIn()
    await vi.waitFor(() => expect(navigateTo).toHaveBeenCalledWith('/repos'))
  })

  it('role_change_within_spa_session_keeps_read_views_and_drops_owner_controls', async () => {
    const owner: Me = { username: 'octo', kind: 'github', role: 'owner' }
    let currentMe: Me = owner
    registerEndpoint('/api/v1/auth/me', () => currentMe)
    registerEndpoint('/api/v1/admin/repos', () => [localRepo, virtualRepo])
    registerEndpoint('/api/v1/admin/stats', () => ({
      repos: 2,
      crates: 5,
      versions: 10,
      cached_blobs: 3,
      blob_bytes: 1536,
      upstreams: [{ repo: 'crates-io', ok: true, last_checked_at: '2026-12-15T11:00:00Z' }],
    }))
    registerEndpoint('/api/v1/admin/audit', (event) => {
      setResponseStatus(event, 403)
      return { errors: [{ detail: 'forbidden' }] }
    })
    registerEndpoint('/api/v1/admin/settings', (event) => {
      setResponseStatus(event, 403)
      return { errors: [{ detail: 'forbidden' }] }
    })

    // Start the session as an owner with the layout mounted.
    const layout = await mountSuspended(DefaultLayout, {
      slots: { default: () => 'page body' },
    })
    mounted.push(layout)
    await vi.waitFor(() => {
      const badge = layout.get('[data-testid="identity-badge"]').text()
      expect(badge).toContain('octo')
      expect(badge).toContain('owner')
    })
    expect(layout.findAll('nav a').map((link) => link.text())).toContain('Audit log')

    // Demote on the server while the SPA still caches `owner`.
    currentMe = { username: 'octo', kind: 'github', role: 'member' }

    // Mounting Setup while cached `owner` hits 403 on settings: Setup must
    // still render its read view and refresh `me` so layout controls update.
    const setup = await mountSuspended(SetupPage, { route: '/setup' })
    mounted.push(setup)
    await vi.waitFor(() => expect(setup.text()).toContain('[registries.curator]'))
    await vi.waitFor(() => expect(layout.get('[data-testid="identity-badge"]').text()).toContain('member'))
    expect(layout.findAll('nav a').map((link) => link.text())).not.toContain('Audit log')
    expect(layout.findAll('nav a').map((link) => link.text())).not.toContain('Settings')

    // Reset cache to stale `owner` to exercise Dashboard hitting 403 on audit.
    useState<Me | null>('me', () => null).value = owner
    const dashboard = await mountSuspended(DashboardPage, { route: '/' })
    mounted.push(dashboard)
    await vi.waitFor(() => expect(dashboard.text()).toContain('1.5 KiB'))
    expect(dashboard.text()).toContain('crates-io')
    expect(dashboard.text()).not.toContain('Recent activity')
    await vi.waitFor(() => expect(useState<Me | null>('me', () => null).value?.role).toBe('member'))
  })
})
