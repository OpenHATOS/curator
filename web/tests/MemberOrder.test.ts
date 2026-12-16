import { describe, it, expect, beforeAll, vi } from 'vitest'
import { mountSuspended, registerEndpoint } from '@nuxt/test-utils/runtime'
import { readBody } from 'h3'
import type { VueWrapper } from '@vue/test-utils'
import MemberOrder from '~/components/MemberOrder.vue'
import type { Repo } from '~/types'

const created = '2026-01-01T00:00:00Z'
const remoteSettings = {
  upstream_index_url: 'https://index.crates.io/',
  metadata_ttl_secs: 600,
  negative_ttl_secs: 300,
  mirror_upstream_yanks: true,
}

const privateRepo: Repo = { name: 'private', kind: 'local', members: [], created_at: created }
const cratesIo: Repo = {
  name: 'crates-io',
  kind: 'remote',
  members: [],
  created_at: created,
  remote: remoteSettings,
}
const rust: Repo = {
  name: 'rust',
  kind: 'virtual',
  members: ['private', 'crates-io'],
  created_at: created,
  virtual: { default_publish_target: 'private' },
}
const allRepos = [privateRepo, cratesIo, rust]

const putUrl = '/api/v1/admin/repos/rust/members'
const getUrl = '/api/v1/admin/repos/rust'

function clickButton(wrapper: VueWrapper, label: string) {
  const button = wrapper.findAll('button').find((item) => item.text() === label)
  if (!button) throw new Error(`no button labelled ${label}`)
  return button.trigger('click')
}

// The owner controls render once /auth/me has answered, so wait for them before acting.
async function mountAsOwner(props: { repo: Repo; allRepos: Repo[] }) {
  const wrapper = await mountSuspended(MemberOrder, { props })
  await vi.waitFor(() => expect(wrapper.find('button[aria-label^="Move"]').exists()).toBe(true))
  return wrapper
}

function memberNames(wrapper: VueWrapper): (string | undefined)[] {
  return wrapper.findAll('li[data-member]').map((row) => row.attributes('data-member'))
}

describe('MemberOrder', () => {
  beforeAll(() => {
    // Mounting outside /login runs the auth middleware, which asks for the session.
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
  })

  it('warns_remote_above_local_before_save', async () => {
    const put = vi.fn()
    registerEndpoint(putUrl, { method: 'PUT', handler: () => (put(), rust) })

    const wrapper = await mountAsOwner({ repo: rust, allRepos })
    expect(wrapper.find('[role="alert"]').exists()).toBe(false)

    await wrapper.get('button[aria-label="Move crates-io up"]').trigger('click')

    expect(wrapper.get('[role="alert"]').text()).toBe(
      'Remote "crates-io" ranks above local "private". If someone publishes one of your private crate names to "crates-io", that name will be served from "crates-io".',
    )
    expect(put).not.toHaveBeenCalled()
  })

  it('keyboard_reorder_buttons', async () => {
    const wrapper = await mountAsOwner({ repo: rust, allRepos })
    expect(memberNames(wrapper)).toEqual(['private', 'crates-io'])
    expect(wrapper.get('button[aria-label="Move private up"]').attributes('disabled')).toBeDefined()

    await wrapper.get('button[aria-label="Move crates-io up"]').trigger('click')
    expect(memberNames(wrapper)).toEqual(['crates-io', 'private'])
    expect(wrapper.get('button[aria-label="Move crates-io up"]').attributes('disabled')).toBeDefined()

    await wrapper.get('button[aria-label="Move crates-io down"]').trigger('click')
    expect(memberNames(wrapper)).toEqual(['private', 'crates-io'])
  })

  it('save_sends_full_order', async () => {
    const sent: unknown[] = []
    registerEndpoint(putUrl, {
      method: 'PUT',
      handler: async (event) => {
        sent.push(await readBody(event))
        return rust
      },
    })
    registerEndpoint(getUrl, {
      method: 'GET',
      handler: () => ({ ...rust, members: ['crates-io', 'private'] }),
    })

    const wrapper = await mountAsOwner({ repo: rust, allRepos })
    await wrapper.get('button[aria-label="Move crates-io up"]').trigger('click')
    await clickButton(wrapper, 'Save')

    await vi.waitFor(() => expect(sent).toEqual([{ members: ['crates-io', 'private'] }]))
  })

  it('reloads_members_after_save', async () => {
    // Another tab reordered the members after this page loaded.
    registerEndpoint(putUrl, { method: 'PUT', handler: () => rust })
    registerEndpoint(getUrl, {
      method: 'GET',
      handler: () => ({ ...rust, members: ['private', 'crates-io'] }),
    })

    const wrapper = await mountAsOwner({ repo: rust, allRepos })
    await wrapper.get('button[aria-label="Move crates-io up"]').trigger('click')
    await clickButton(wrapper, 'Save')

    await vi.waitFor(() =>
      expect(memberNames(wrapper)).toEqual(['private', 'crates-io']),
    )
    const saved = wrapper.emitted('saved')
    expect(saved?.[0]?.[0]).toMatchObject({ members: ['private', 'crates-io'] })
  })
})
