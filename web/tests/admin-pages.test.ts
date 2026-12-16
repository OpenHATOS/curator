import { describe, it, expect, beforeAll, vi } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import { getQuery } from 'h3'
import SettingsPage from '~/pages/settings.vue'
import SetupPage from '~/pages/setup.vue'
import AuditPage from '~/pages/audit.vue'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

const created = '2026-01-01T00:00:00Z'
const repos = [
  { name: 'private', kind: 'local', members: [], created_at: created },
  { name: 'rust', kind: 'virtual', members: ['private'], created_at: created, virtual: null },
]

beforeAll(() => {
  registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
})

describe('settings page', () => {
  it('read_warning_shows_only_when_auth_is_off', async () => {
    registerEndpoint('/api/v1/admin/settings', () => ({
      public_url: null,
      require_auth_for_read: true,
    }))
    const wrapper = await mountSuspended(SettingsPage, { route: '/settings' })
    await vi.waitFor(() => expect(wrapper.find('[role="switch"]').exists()).toBe(true))
    expect(wrapper.text()).not.toContain('Anyone who can reach this server can read private crates.')

    await wrapper.get('[role="switch"]').trigger('click')

    expect(wrapper.text()).toContain('Anyone who can reach this server can read private crates.')
  })

  it('https_url_shows_the_secure_cookie_hint', async () => {
    const hint =
      'An https public URL makes the session cookie Secure: signing in over plain http will stop working.'
    registerEndpoint('/api/v1/admin/settings', () => ({
      public_url: null,
      require_auth_for_read: true,
    }))
    const wrapper = await mountSuspended(SettingsPage, { route: '/settings' })
    await vi.waitFor(() => expect(wrapper.find('input[name="public_url"]').exists()).toBe(true))
    expect(wrapper.text()).not.toContain(hint)

    await wrapper.get('input[name="public_url"]').setValue('http://curator.example')
    expect(wrapper.text()).not.toContain(hint)

    await wrapper.get('input[name="public_url"]').setValue('https://curator.example')
    expect(wrapper.text()).toContain(hint)

    await wrapper.get('input[name="public_url"]').setValue('')
    expect(wrapper.text()).not.toContain(hint)
  })

  it('rejects_non_http_url_and_sends_nothing', async () => {
    const put = vi.fn()
    registerEndpoint('/api/v1/admin/settings', {
      method: 'PUT',
      handler: () => {
        put()
        return { public_url: null, require_auth_for_read: true }
      },
    })
    registerEndpoint('/api/v1/admin/settings', () => ({
      public_url: null,
      require_auth_for_read: true,
    }))
    const wrapper = await mountSuspended(SettingsPage, { route: '/settings' })
    await vi.waitFor(() => expect(wrapper.find('input[name="public_url"]').exists()).toBe(true))

    await wrapper.get('input[name="public_url"]').setValue('ftp://curator.example')
    await wrapper.get('form').trigger('submit')

    expect(wrapper.text()).toContain('Enter an http or https URL.')
    expect(put).not.toHaveBeenCalled()
  })
})

describe('setup page', () => {
  it('uses_public_url_and_defaults', async () => {
    registerEndpoint('/api/v1/admin/repos', () => repos)
    registerEndpoint('/api/v1/admin/settings', () => ({
      public_url: 'https://c.example/',
      require_auth_for_read: true,
    }))
    const wrapper = await mountSuspended(SetupPage, { route: '/setup' })

    await vi.waitFor(() => expect(wrapper.text()).toContain('[registries.curator]'))
    expect(wrapper.text()).toContain('index = "sparse+https://c.example/r/rust/index/"')
    expect(wrapper.text()).toContain('cargo login --registry curator <token>')
    expect(wrapper.get('a[href="/tokens?create=read"]').exists()).toBe(true)
  })
})

describe('setup registry name', () => {
  it('rejects_crates_io_because_cargo_reserves_that_source_name', async () => {
    registerEndpoint('/api/v1/admin/repos', () => repos)
    registerEndpoint('/api/v1/admin/settings', () => ({
      public_url: null,
      require_auth_for_read: true,
    }))
    const wrapper = await mountSuspended(SetupPage, { route: '/setup' })
    await vi.waitFor(() => expect(wrapper.find('input[name="registry_name"]').exists()).toBe(true))

    await wrapper.get('input[name="registry_name"]').setValue('crates-io')

    expect(wrapper.text()).toContain('crates-io is reserved for crates.io. Choose another name.')
    expect(wrapper.text()).not.toContain('[registries.crates-io]')
    expect(wrapper.text()).not.toContain('replace-with = "crates-io"')
  })
})

describe('audit page', () => {
  it('filter_sends_action_and_details_expand', async () => {
    const queries: Record<string, string>[] = []
    registerEndpoint('/api/v1/admin/audit', (event) => {
      const query = getQuery(event) as Record<string, string>
      queries.push(query)
      return {
        items: [
          {
            id: 4,
            at: '2026-12-15T11:30:00Z',
            actor: 'admin',
            action: 'token.create',
            target: '9',
            details: { name: 'ci' },
          },
        ],
        total: 1,
      }
    })
    const wrapper = await mountSuspended(AuditPage, { route: '/audit' })
    await vi.waitFor(() =>
      expect(wrapper.find('button[aria-controls="audit-details-4"]').exists()).toBe(true),
    )

    await wrapper.get('button[aria-controls="audit-details-4"]').trigger('click')
    expect(wrapper.text()).toContain('"name": "ci"')

    await wrapper.get('input[name="action"]').setValue('token.create')
    await wrapper.get('form').trigger('submit')

    await vi.waitFor(() => expect(queries.at(-1)?.action).toBe('token.create'))
    expect(queries.at(-1)?.page).toBe('1')
    expect(queries.at(-1)?.per_page).toBe('20')
  })
})
