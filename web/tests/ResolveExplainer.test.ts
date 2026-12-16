import { describe, it, expect, beforeAll, vi } from 'vitest'
import { mountSuspended, registerEndpoint } from '@nuxt/test-utils/runtime'
import ResolveExplainer from '~/components/ResolveExplainer.vue'
import type { Repo, ResolveResult } from '~/types'

const rustRepo: Repo = {
  name: 'rust',
  kind: 'virtual',
  members: ['private', 'crates-io'],
  created_at: '2026-01-01T00:00:00Z',
  virtual: { default_publish_target: 'private' },
}

describe('ResolveExplainer', () => {
  beforeAll(() => {
    // Mounting outside /login runs the auth middleware, which asks for the session.
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin' }))
    registerEndpoint('/api/v1/admin/repos/rust', () => rustRepo)
  })

  it('explainer_shows_fail_closed', async () => {
    const result: ResolveResult = {
      virtual_repo: 'rust',
      crate_name: 'serde',
      fail_closed: true,
      multiple_members_have_name: false,
      members: [
        { member: 'private', kind: 'local', state: 'absent' },
        { member: 'crates-io', kind: 'remote', state: 'unavailable' },
      ],
    }
    registerEndpoint('/api/v1/admin/resolve/rust/serde', () => result)

    const wrapper = await mountSuspended(ResolveExplainer, { props: { virtualRepo: 'rust' } })
    await wrapper.get('input[name="crate"]').setValue('serde')
    await wrapper.get('form').trigger('submit')

    await vi.waitFor(() => expect(wrapper.text()).toContain('Fails closed at crates-io'))
  })

  it('owner_headline_marks_unchecked_members', async () => {
    const result: ResolveResult = {
      virtual_repo: 'rust',
      crate_name: 'tokio',
      owner: 'private',
      fail_closed: false,
      multiple_members_have_name: false,
      members: [{ member: 'private', kind: 'local', state: 'owns' }],
    }
    registerEndpoint('/api/v1/admin/resolve/rust/tokio', () => result)

    const wrapper = await mountSuspended(ResolveExplainer, { props: { virtualRepo: 'rust' } })
    await wrapper.get('input[name="crate"]').setValue('tokio')
    await wrapper.get('form').trigger('submit')

    await vi.waitFor(() => expect(wrapper.text()).toContain('Served from private'))
    expect(wrapper.text()).toContain('not checked')
  })
})
