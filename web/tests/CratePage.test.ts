import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { registerEndpoint, mockNuxtImport, mountSuspended } from '@nuxt/test-utils/runtime'
import { readBody, setResponseStatus } from 'h3'
import type { VueWrapper } from '@vue/test-utils'
import CratePage from '~/pages/crates/[repo]/[name].vue'
import type { CrateDetail, CrateVersion, Repo } from '~/types'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

const created = '2026-01-01T00:00:00Z'
const localRepo: Repo = { name: 'private', kind: 'local', members: [], created_at: created }
const remoteRepo: Repo = {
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
}

function version(overrides: Partial<CrateVersion> & { version: string }): CrateVersion {
  return {
    cksum: 'a'.repeat(64),
    yanked: false,
    upstream_yanked: false,
    yank_override: null,
    cached: true,
    fetched_at: '2026-12-15T10:00:00Z',
    published_at: null,
    ...overrides,
  }
}

function detail(repo: string, versions: CrateVersion[]): CrateDetail {
  return { repo, name: 'serde', versions, tombstone: versions.length === 0 }
}

/** The confirm modal renders into a portal on document.body. The newest dialog is the open one. */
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

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

beforeEach(() => {
  navigateTo.mockClear()
  registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
})

const mounted: { unmount: () => void }[] = []

async function mountPage(route: string, attachTo?: HTMLElement) {
  const wrapper = await mountSuspended(CratePage, { route, attachTo })
  mounted.push(wrapper)
  return wrapper
}

afterEach(() => {
  for (const wrapper of mounted.splice(0)) wrapper.unmount()
})

describe('crate page', () => {
  it('release_name_requires_typed_confirmation', async () => {
    const deletes: string[] = []
    registerEndpoint('/api/v1/admin/repos/private', () => localRepo)
    registerEndpoint('/api/v1/admin/repos/private/crates/serde', () => detail('private', []))
    registerEndpoint('/api/v1/admin/repos/private/crates/serde', {
      method: 'DELETE',
      handler: (event) => {
        deletes.push('DELETE')
        setResponseStatus(event, 204)
        return null
      },
    })

    const wrapper = await mountPage('/crates/private/serde')
    await vi.waitFor(() => expect(wrapper.text()).toContain('reserved by private'))

    pageButton(wrapper, 'Release name').trigger('click')
    await vi.waitFor(() => expect(openDialog()).toBeDefined())
    expect(deletes).toEqual([])

    dialogButton('Cancel').click()
    await pause(50)
    expect(deletes).toEqual([])

    pageButton(wrapper, 'Release name').trigger('click')
    await vi.waitFor(() => expect(openDialog()).toBeDefined())
    const input = openDialog()!.querySelector('input') as HTMLInputElement
    input.value = 'serd'
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await pause(10)
    expect(deletes).toEqual([])
    expect(dialogButton('Release name').disabled).toBe(true)

    input.value = 'serde'
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await vi.waitFor(() => expect(dialogButton('Release name').disabled).toBe(false))
    dialogButton('Release name').click()

    await vi.waitFor(() => expect(deletes).toEqual(['DELETE']))
    await vi.waitFor(() => expect(navigateTo).toHaveBeenCalledWith('/crates?repo=private'))
  })

  it('remote_shows_override_menu_not_delete', async () => {
    registerEndpoint('/api/v1/admin/repos/crates-io', () => remoteRepo)
    registerEndpoint('/api/v1/admin/repos/crates-io/crates/serde', () =>
      detail('crates-io', [version({ version: '1.0.0' })]),
    )

    const wrapper = await mountPage('/crates/crates-io/serde')

    await vi.waitFor(() => expect(wrapper.text()).toContain('1.0.0'))
    expect(wrapper.text()).toContain('Override')
    expect(wrapper.text()).not.toContain('In crates-io')
    expect(wrapper.text()).not.toContain('Delete version')
    expect(wrapper.text()).not.toContain('Release name')
  })

  it('override_follow_upstream_sends_null', async () => {
    let patched: unknown
    registerEndpoint('/api/v1/admin/repos/crates-io', () => remoteRepo)
    registerEndpoint('/api/v1/admin/repos/crates-io/crates/serde', () =>
      detail('crates-io', [version({ version: '1.0.0', yank_override: true, yanked: true })]),
    )
    registerEndpoint('/api/v1/admin/repos/crates-io/crates/serde/versions/1.0.0/yank-override', {
      method: 'PUT',
      handler: async (event) => {
        patched = await readBody(event)
        setResponseStatus(event, 204)
        return null
      },
    })

    const wrapper = await mountPage('/crates/crates-io/serde')
    await vi.waitFor(() => expect(wrapper.text()).toContain('1.0.0'))

    // The menu is opened from the keyboard, the same path a keyboard user takes.
    pageButton(wrapper, 'Override').trigger('keydown', { key: 'ArrowDown' })
    await vi.waitFor(() =>
      expect(
        [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].some(
          (item) => item.textContent?.trim() === 'Follow upstream',
        ),
      ).toBe(true),
    )
    const item = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
      (entry) => entry.textContent?.trim() === 'Follow upstream',
    )!
    item.click()

    await vi.waitFor(() => expect(patched).toEqual({ yanked: null }))
  })

  it('tombstone_notice', async () => {
    registerEndpoint('/api/v1/admin/repos/private', () => localRepo)
    registerEndpoint('/api/v1/admin/repos/private/crates/serde', () => detail('private', []))

    const wrapper = await mountPage('/crates/private/serde')

    await vi.waitFor(() =>
      expect(wrapper.text()).toContain(
        'This name is reserved by private with no versions. Release the name to let lower-precedence repositories serve it.',
      ),
    )
  })

  it('yank_badge_labels', async () => {
    registerEndpoint('/api/v1/admin/repos/crates-io', () => remoteRepo)
    registerEndpoint('/api/v1/admin/repos/crates-io/crates/serde', () =>
      detail('crates-io', [
        version({ version: '1.0.0', yanked: true, upstream_yanked: true }),
        version({ version: '1.1.0', yanked: true, upstream_yanked: true, yank_override: true }),
        version({ version: '1.2.0', yanked: false, upstream_yanked: true, yank_override: false }),
        version({ version: '1.3.0', yanked: true, upstream_yanked: false }),
        version({ version: '1.4.0' }),
      ]),
    )

    const wrapper = await mountPage('/crates/crates-io/serde')
    await vi.waitFor(() => expect(wrapper.text()).toContain('1.4.0'))

    const rowText = (value: string) =>
      wrapper.findAll('tbody tr').find((row) => row.text().includes(value))!.text()
    expect(rowText('1.0.0')).toContain('upstream yanked')
    expect(rowText('1.1.0')).toContain('yanked (override)')
    expect(rowText('1.2.0')).toContain('available (override)')
    expect(rowText('1.3.0')).toContain('yanked')
    expect(rowText('1.3.0')).not.toContain('upstream yanked')
    expect(rowText('1.4.0')).not.toMatch(/yanked|available|ok/)
    expect(rowText('1.4.0')).toContain('—')
  })

  it('versions_table_stays_mounted_while_reloading_after_an_override', async () => {
    let reloads = 0
    let finishReload: () => void = () => {}
    registerEndpoint('/api/v1/admin/repos/crates-io', () => remoteRepo)
    registerEndpoint('/api/v1/admin/repos/crates-io/crates/serde', async () => {
      reloads += 1
      if (reloads === 1) {
        return detail('crates-io', [version({ version: '1.0.0', yank_override: true, yanked: true })])
      }
      await new Promise<void>((resolve) => (finishReload = resolve))
      return detail('crates-io', [version({ version: '1.0.0', yank_override: false, yanked: false })])
    })
    registerEndpoint('/api/v1/admin/repos/crates-io/crates/serde/versions/1.0.0/yank-override', {
      method: 'PUT',
      handler: (event) => {
        setResponseStatus(event, 204)
        return null
      },
    })

    const wrapper = await mountPage('/crates/crates-io/serde', document.body)
    await vi.waitFor(() => expect(wrapper.text()).toContain('1.0.0'))

    pageButton(wrapper, 'Override').trigger('keydown', { key: 'ArrowDown' })
    await vi.waitFor(() => expect(document.querySelector('[role="menuitem"]')).not.toBeNull())
    const forceAvailable = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
      (entry) => entry.textContent?.trim() === 'Force available',
    )!
    forceAvailable.click()

    await vi.waitFor(() => expect(reloads).toBe(2))
    expect(wrapper.find('table').exists()).toBe(true)
    expect(wrapper.text()).not.toContain('Loading…')

    finishReload()
    await vi.waitFor(() => expect(wrapper.text()).toContain('available (override)'))
    expect(wrapper.find('table').exists()).toBe(true)
    await vi.waitFor(() => expect(document.activeElement?.id).toBe('override-1.0.0'))
  })

  it('delete_warns_when_it_is_the_last_version', async () => {
    registerEndpoint('/api/v1/admin/repos/private', () => localRepo)
    registerEndpoint('/api/v1/admin/repos/private/crates/serde', () =>
      detail('private', [version({ version: '1.0.0' })]),
    )

    const wrapper = await mountPage('/crates/private/serde')
    await vi.waitFor(() => expect(wrapper.text()).toContain('1.0.0'))

    pageButton(wrapper, 'Delete version').trigger('click')
    await vi.waitFor(() => expect(openDialog()).toBeDefined())
    expect(openDialog()!.textContent).toContain(
      'This is the last version. The name stays reserved by private until you release it.',
    )
  })

  it('delete_does_not_warn_when_other_versions_remain', async () => {
    registerEndpoint('/api/v1/admin/repos/private', () => localRepo)
    registerEndpoint('/api/v1/admin/repos/private/crates/serde', () =>
      detail('private', [version({ version: '1.0.0' }), version({ version: '1.1.0' })]),
    )

    const wrapper = await mountPage('/crates/private/serde')
    await vi.waitFor(() => expect(wrapper.text()).toContain('1.1.0'))

    wrapper.findAll('button').find((item) => item.attributes('aria-label') === 'Delete version 1.0.0')!.trigger('click')
    await vi.waitFor(() => expect(openDialog()).toBeDefined())
    expect(openDialog()!.textContent).not.toContain('This is the last version.')
  })

  it('release_confirm_uses_the_server_name_casing', async () => {
    const deletes: string[] = []
    registerEndpoint('/api/v1/admin/repos/private', () => localRepo)
    registerEndpoint('/api/v1/admin/repos/private/crates/serde', () => ({
      ...detail('private', []),
      name: 'Serde',
    }))
    registerEndpoint('/api/v1/admin/repos/private/crates/serde', {
      method: 'DELETE',
      handler: (event) => {
        deletes.push('DELETE')
        setResponseStatus(event, 204)
        return null
      },
    })

    const wrapper = await mountPage('/crates/private/serde')
    await vi.waitFor(() => expect(wrapper.text()).toContain('reserved by private'))

    pageButton(wrapper, 'Release name').trigger('click')
    await vi.waitFor(() => expect(openDialog()).toBeDefined())
    expect(openDialog()!.textContent).toContain('Serde')

    const input = openDialog()!.querySelector('input') as HTMLInputElement
    input.value = 'serde'
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await pause(10)
    expect(dialogButton('Release name').disabled).toBe(true)

    input.value = 'Serde'
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await vi.waitFor(() => expect(dialogButton('Release name').disabled).toBe(false))
    dialogButton('Release name').click()
    await vi.waitFor(() => expect(deletes).toEqual(['DELETE']))
  })

  it('version_table_shows_the_policy_badge_with_its_reasons', async () => {
    registerEndpoint('/api/v1/admin/repos/crates-io', () => remoteRepo)
    registerEndpoint('/api/v1/admin/repos/crates-io/crates/serde', () => ({
      ...detail('crates-io', [
        version({
          version: '0.9.34',
          policy: 'blocked',
          blocked_reasons: [
            {
              rule: 'vulnerable',
              message: 'serde 0.9.34 is affected by RUSTSEC-2099-0012',
              advisory_id: 'RUSTSEC-2099-0012',
              used_fallback_date: false,
            },
          ],
        }),
        version({ version: '1.0.0', policy: 'allowed' }),
      ]),
    }))

    const wrapper = await mountPage('/crates/crates-io/serde')
    await vi.waitFor(() => expect(wrapper.text()).toContain('1.0.0'))

    const rowText = (value: string) =>
      wrapper.findAll('tbody tr').find((row) => row.text().includes(value))!.text()
    expect(rowText('0.9.34')).toContain('blocked')
    expect(rowText('0.9.34')).toContain('RUSTSEC-2099-0012')
    expect(rowText('1.0.0')).not.toContain('blocked')
  })
})
