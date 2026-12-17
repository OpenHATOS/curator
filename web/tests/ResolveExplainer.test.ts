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
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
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

    await vi.waitFor(() => expect(wrapper.text()).toContain('serde: Fails closed at crates-io'))
  })

  it('headline_names_the_crate_when_not_found', async () => {
    const result: ResolveResult = {
      virtual_repo: 'rust',
      crate_name: 'nothing-here',
      fail_closed: false,
      multiple_members_have_name: false,
      members: [{ member: 'private', kind: 'local', state: 'absent' }],
    }
    registerEndpoint('/api/v1/admin/resolve/rust/nothing-here', () => result)

    const wrapper = await mountSuspended(ResolveExplainer, { props: { virtualRepo: 'rust' } })
    await wrapper.get('input[name="crate"]').setValue('nothing-here')
    await wrapper.get('form').trigger('submit')

    await vi.waitFor(() => expect(wrapper.text()).toContain('nothing-here: Not found'))
  })

  it('new_lookup_clears_the_previous_result', async () => {
    const first: ResolveResult = {
      virtual_repo: 'rust',
      crate_name: 'tokio',
      owner: 'private',
      fail_closed: false,
      multiple_members_have_name: false,
      members: [{ member: 'private', kind: 'local', state: 'owns' }],
    }
    let release: () => void = () => {}
    registerEndpoint('/api/v1/admin/resolve/rust/tokio', () => first)
    registerEndpoint('/api/v1/admin/resolve/rust/slow', async () => {
      await new Promise<void>((resolve) => (release = resolve))
      return { ...first, crate_name: 'slow', owner: 'crates-io' }
    })

    const wrapper = await mountSuspended(ResolveExplainer, { props: { virtualRepo: 'rust' } })
    await wrapper.get('input[name="crate"]').setValue('tokio')
    await wrapper.get('form').trigger('submit')
    await vi.waitFor(() => expect(wrapper.text()).toContain('tokio: Served from private'))

    await wrapper.get('input[name="crate"]').setValue('slow')
    await wrapper.get('form').trigger('submit')

    await vi.waitFor(() => expect(wrapper.text()).not.toContain('tokio: Served from private'))
    expect(wrapper.find('[role="status"]').exists()).toBe(false)

    release()
    await vi.waitFor(() => expect(wrapper.text()).toContain('slow: Served from crates-io'))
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

    await vi.waitFor(() => expect(wrapper.text()).toContain('tokio: Served from private'))
    expect(wrapper.text()).toContain('not checked')
  })

  it('precedence_tie_notice_uses_neutral_tone', async () => {
    const result: ResolveResult = {
      virtual_repo: 'rust',
      crate_name: 'serde',
      owner: 'private',
      fail_closed: false,
      multiple_members_have_name: true,
      members: [
        { member: 'private', kind: 'local', state: 'owns' },
        { member: 'crates-io', kind: 'remote', state: 'unchecked' },
      ],
    }
    registerEndpoint('/api/v1/admin/resolve/rust/serde', () => result)

    const wrapper = await mountSuspended(ResolveExplainer, { props: { virtualRepo: 'rust' } })
    await wrapper.get('input[name="crate"]').setValue('serde')
    await wrapper.get('form').trigger('submit')

    const noticeText = 'More than one member has this crate name. The member higher in the order is served.'
    await vi.waitFor(() => expect(wrapper.text()).toContain(noticeText))

    const notice = wrapper.findAll('[role="status"]').find((el) => el.text().includes(noticeText))
    expect(notice).toBeDefined()
    expect(notice!.classes()).toContain('border-[var(--ui-border-accented)]')
    expect(notice!.classes()).not.toContain('border-[var(--ui-warning)]/35')
    expect(notice!.html()).toContain('text-[var(--ui-text-toned)]')
    expect(notice!.html()).not.toContain('text-[var(--ui-warning)]')
  })
})
