import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import { readBody, setResponseStatus } from 'h3'
import type { VueWrapper } from '@vue/test-utils'
import CurationPage from '~/pages/curation.vue'
import type { BlockedVersionView, Me, RuleView, WaiverView } from '~/types'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

const created = '2026-12-15T10:00:00Z'

/** A rule as the server returns it. The generated type for params is an empty record, hence the cast. */
function rule(name: string, enabled: boolean, mode: string, params: Record<string, unknown>): RuleView {
  return { rule: name, enabled, mode, params: params as RuleView['params'] }
}

// The server lists rules ordered by name.
const rules: RuleView[] = [
  rule('immature', true, 'enforce', { min_age_days: 2, relax_cve: true, relax_min_cvss: null }),
  rule('single_version', true, 'enforce', {}),
  rule('stale', true, 'enforce', { max_age_months: 18 }),
  rule('unmaintained', true, 'enforce', {}),
  rule('vulnerable', true, 'enforce', { include_unsound: false }),
]

const waiver: WaiverView = {
  id: 7,
  repo: 'crates-io',
  crate_name: 'serde_yaml',
  version_req: null,
  rule: 'unmaintained',
  reason: 'vetted for our config loader',
  created_by: 'admin',
  created_at: created,
  expires_at: null,
  revoked_at: null,
  active: true,
}

const blockedItem: BlockedVersionView = {
  repo: 'crates-io',
  crate_name: 'serde',
  version: '0.9.34',
  rules: ['vulnerable'],
  blocked_at: created,
}

const syncStatus = { synced_at: created, status: 'ok', error: null, advisory_count: 12 }

/** The confirm and create dialogs render into a portal on document.body. The newest dialog is the open one. */
function openDialog(): HTMLElement | undefined {
  const dialogs = document.querySelectorAll<HTMLElement>('[role="dialog"]')
  return dialogs[dialogs.length - 1]
}

function dialogButton(label: string): HTMLButtonElement {
  const dialog = openDialog()
  const found = [...(dialog?.querySelectorAll<HTMLButtonElement>('button') ?? [])].find(
    (item) => item.textContent?.trim() === label,
  )
  if (!found) throw new Error(`no dialog button labelled ${label}`)
  return found
}

function pageButton(wrapper: VueWrapper, label: string) {
  const button = wrapper.findAll('button').find((item) => item.text() === label)
  if (!button) throw new Error(`no button labelled ${label}`)
  return button
}

function registerOwner(role: 'owner' | 'member' = 'owner') {
  registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role }))
}

/** The signed-in user is shared state, so each test clears it and waits for its own role to load. */
async function waitForRole(role: Me['role']) {
  const me = useState<Me | null>('me', () => null)
  await vi.waitFor(() => expect(me.value?.role).toBe(role))
}

function registerReads() {
  registerEndpoint('/api/v1/admin/curation/rules', () => rules)
  registerEndpoint('/api/v1/admin/curation/waivers', () => [waiver])
  registerEndpoint('/api/v1/admin/curation/blocked', () => ({ items: [], total: 0 }))
  registerEndpoint('/api/v1/admin/curation/advisories/status', () => syncStatus)
}

const mounted: { unmount: () => void }[] = []

async function mountPage(attachTo?: HTMLElement) {
  const wrapper = await mountSuspended(CurationPage, { route: '/curation', attachTo })
  mounted.push(wrapper)
  return wrapper
}

beforeEach(() => {
  navigateTo.mockClear()
  useState<Me | null>('me', () => null).value = null
  registerOwner('owner')
})

afterEach(() => {
  for (const wrapper of mounted.splice(0)) wrapper.unmount()
})

describe('curation page', () => {
  it('curation page lists rules and saves a changed parameter', async () => {
    let saved: unknown
    registerReads()
    registerEndpoint('/api/v1/admin/curation/rules/immature', {
      method: 'PUT',
      handler: async (event) => {
        saved = await readBody(event)
        setResponseStatus(event, 200)
        return rule('immature', true, 'enforce', (saved as { params: object }).params)
      },
    })

    const wrapper = await mountPage()
    await vi.waitFor(() => expect(wrapper.find('input[name="immature_min_age_days"]').exists()).toBe(true))

    for (const name of ['immature', 'single_version', 'stale', 'unmaintained', 'vulnerable']) {
      expect(wrapper.text()).toContain(name)
    }

    await wrapper.get('input[name="immature_min_age_days"]').setValue('5')
    await wrapper.get('form[aria-label="Immature rule"]').trigger('submit')

    await vi.waitFor(() =>
      expect(saved).toEqual({
        enabled: true,
        mode: 'enforce',
        params: { min_age_days: 5, relax_cve: true, relax_min_cvss: null },
      }),
    )
  })

  it('rejects a negative age before anything is sent', async () => {
    let puts = 0
    registerReads()
    registerEndpoint('/api/v1/admin/curation/rules/stale', {
      method: 'PUT',
      handler: (event) => {
        puts += 1
        setResponseStatus(event, 200)
        return rules[2]
      },
    })

    const wrapper = await mountPage()
    await vi.waitFor(() => expect(wrapper.find('input[name="stale_max_age_months"]').exists()).toBe(true))

    await wrapper.get('input[name="stale_max_age_months"]').setValue('-1')
    await wrapper.get('form[aria-label="Stale rule"]').trigger('submit')

    expect(wrapper.text()).toContain('Enter a whole number of months, zero or more.')
    expect(puts).toBe(0)
  })

  it('create waiver from a blocked row is prefilled for that version and rule', async () => {
    let posted: unknown
    registerReads()
    registerEndpoint('/api/v1/admin/curation/blocked', () => ({ items: [blockedItem], total: 1 }))
    registerEndpoint('/api/v1/admin/curation/waivers', {
      method: 'POST',
      handler: async (event) => {
        posted = await readBody(event)
        setResponseStatus(event, 201)
        return { ...waiver, crate_name: 'serde', version_req: '=0.9.34', rule: 'vulnerable' }
      },
    })

    const wrapper = await mountPage(document.body)
    await vi.waitFor(() =>
      expect(wrapper.find('button[aria-label="Create waiver for serde 0.9.34, rule vulnerable"]').exists()).toBe(true),
    )
    wrapper.get('button[aria-label="Create waiver for serde 0.9.34, rule vulnerable"]').trigger('click')

    await vi.waitFor(() => expect(openDialog()).toBeDefined())
    const version = openDialog()!.querySelector<HTMLInputElement>('input[name="version_req"]')
    expect(version?.value).toBe('=0.9.34')

    const reason = openDialog()!.querySelector<HTMLInputElement>('input[name="reason"]')!
    reason.value = 'vetted by the team'
    reason.dispatchEvent(new Event('input', { bubbles: true }))
    await vi.waitFor(() => expect(dialogButton('Create waiver').disabled).toBe(false))
    dialogButton('Create waiver').click()

    await vi.waitFor(() =>
      expect(posted).toEqual({
        repo: 'crates-io',
        crate: 'serde',
        version_req: '=0.9.34',
        rule: 'vulnerable',
        reason: 'vetted by the team',
      }),
    )
  })

  it('sync now runs the advisory sync and reloads its status', async () => {
    let synced = 0
    let statusReads = 0
    registerOwner('owner')
    registerEndpoint('/api/v1/admin/curation/rules', () => rules)
    registerEndpoint('/api/v1/admin/curation/waivers', () => [])
    registerEndpoint('/api/v1/admin/curation/blocked', () => ({ items: [], total: 0 }))
    registerEndpoint('/api/v1/admin/curation/advisories/status', () => {
      statusReads += 1
      return { ...syncStatus, advisory_count: statusReads === 1 ? 12 : 13 }
    })
    registerEndpoint('/api/v1/admin/curation/advisories/sync', {
      method: 'POST',
      handler: (event) => {
        synced += 1
        setResponseStatus(event, 200)
        return { advisories: 13, changed: true }
      },
    })

    const wrapper = await mountPage()
    await vi.waitFor(() => expect(wrapper.text()).toContain('12 advisories'))

    pageButton(wrapper, 'Sync now').trigger('click')

    await vi.waitFor(() => expect(synced).toBe(1))
    await vi.waitFor(() => expect(wrapper.text()).toContain('13 advisories'))
  })

  it('members see the policies but no write controls', async () => {
    registerOwner('member')
    registerReads()
    registerEndpoint('/api/v1/admin/curation/blocked', () => ({ items: [blockedItem], total: 1 }))

    const wrapper = await mountPage()
    await vi.waitFor(() => expect(wrapper.find('input[name="immature_min_age_days"]').exists()).toBe(true))
    await waitForRole('member')

    expect(wrapper.find('button[aria-label="Save immature rule"]').exists()).toBe(false)
    expect(wrapper.find('button[aria-label="Revoke waiver for serde_yaml"]').exists()).toBe(false)
    expect(wrapper.find('button[aria-label="Create waiver for serde 0.9.34, rule vulnerable"]').exists()).toBe(false)
    expect(wrapper.text()).not.toContain('Sync now')
  })
})
