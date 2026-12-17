import { describe, it, expect } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import CollectionLabel from '~/components/CollectionLabel.vue'
import CrateTag from '~/components/CrateTag.vue'

describe('CollectionLabel', () => {
  it('renders title, kind below title, hairline credit line, and state indicators', async () => {
    const wrapper = await mountSuspended(CollectionLabel, {
      props: {
        title: 'crates-io',
        kindLine: 'Remote cache',
        creditLine: 'On loan from index.crates.io',
        state: 'degraded',
        stateLabel: 'Serving cache · timeout',
        to: '/repos/crates-io',
      },
    })

    const text = wrapper.text()
    expect(text.indexOf('crates-io')).toBeLessThan(text.indexOf('Remote cache'))
    expect(text.indexOf('Remote cache')).toBeLessThan(
      text.indexOf('On loan from index.crates.io'),
    )
    expect(wrapper.html()).toContain('outline-[var(--ui-warning)]')
    expect(wrapper.get('a').attributes('href')).toBe('/repos/crates-io')
  })

  it('uses label-red on the label and ui-error on the wall outline when refusing', async () => {
    const wrapper = await mountSuspended(CollectionLabel, {
      props: {
        title: 'private',
        kindLine: 'Local collection',
        creditLine: 'Permanent collection · private',
        state: 'refusing',
        stateLabel: 'Refusing requests',
      },
    })

    expect(wrapper.html()).toContain('bg-[var(--label-red)]')
    expect(wrapper.html()).toContain('outline-[var(--ui-error)]')
  })
})

describe('CrateTag', () => {
  it('renders crate name, version count, and owning collection credit line', async () => {
    const wrapper = await mountSuspended(CrateTag, {
      props: {
        crate: { repo: 'private', name: 'hatos-proto', latest: '0.7.1', versions: 6 },
        creditLine: 'Permanent collection · private',
        permanent: true,
      },
    })

    expect(wrapper.text()).toContain('hatos-proto')
    expect(wrapper.text()).toContain('0.7.1 · 6 versions')
    expect(wrapper.text()).toContain('Permanent collection · private')
    expect(wrapper.get('a').attributes('href')).toBe('/crates/private/hatos-proto')
  })
})
