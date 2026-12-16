import { describe, it, expect, beforeAll } from 'vitest'
import { mountSuspended, registerEndpoint } from '@nuxt/test-utils/runtime'
import RepoForm from '~/components/RepoForm.vue'
import type { Repo } from '~/types'

const remoteRepo: Repo = {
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
}

const upstreamField = 'input[name="upstream_index_url"]'

describe('RepoForm', () => {
  beforeAll(() => {
    // Mounting outside /login runs the auth middleware, which asks for the session.
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'admin', kind: 'password', role: 'owner' }))
  })

  it('remote_fields_only_for_remote_kind', async () => {
    const wrapper = await mountSuspended(RepoForm, { props: { mode: 'create' } })
    const kind = wrapper.get('select[name="kind"]')

    expect(wrapper.find(upstreamField).exists()).toBe(true)

    await kind.setValue('local')
    expect(wrapper.find(upstreamField).exists()).toBe(false)

    await kind.setValue('virtual')
    expect(wrapper.find(upstreamField).exists()).toBe(false)

    await kind.setValue('remote')
    expect(wrapper.find(upstreamField).exists()).toBe(true)
  })

  it('rejects_invalid_name', async () => {
    const wrapper = await mountSuspended(RepoForm, { props: { mode: 'create' } })

    await wrapper.get('input[name="name"]').setValue('Bad_Name')
    await wrapper.get('form').trigger('submit')

    expect(wrapper.text()).toContain('lowercase letters')
    expect(wrapper.emitted('submit')).toBeUndefined()
  })

  it('emits_create_payload_with_defaults', async () => {
    const wrapper = await mountSuspended(RepoForm, { props: { mode: 'create' } })

    await wrapper.get('input[name="name"]').setValue('my-remote')
    await wrapper.get('form').trigger('submit')

    expect(wrapper.emitted('submit')).toEqual([
      [
        {
          name: 'my-remote',
          kind: 'remote',
          remote: {
            upstream_index_url: 'https://index.crates.io/',
            metadata_ttl_secs: 600,
            negative_ttl_secs: 300,
            mirror_upstream_yanks: true,
          },
        },
      ],
    ])
  })

  it('edit_mode_locks_name_and_kind_and_emits_update', async () => {
    const wrapper = await mountSuspended(RepoForm, {
      props: { mode: 'edit', initial: remoteRepo },
    })

    expect(wrapper.get('input[name="name"]').attributes('disabled')).toBeDefined()
    expect(wrapper.get('select[name="kind"]').attributes('disabled')).toBeDefined()

    await wrapper.get('input[name="metadata_ttl_secs"]').setValue('120')
    await wrapper.get('form').trigger('submit')

    expect(wrapper.emitted('submit')).toEqual([
      [
        {
          remote: {
            upstream_index_url: 'https://index.crates.io/',
            metadata_ttl_secs: 120,
            negative_ttl_secs: 300,
            mirror_upstream_yanks: true,
          },
        },
      ],
    ])
  })
})
