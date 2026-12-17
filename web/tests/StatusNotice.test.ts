import { describe, it, expect } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import StatusNotice from '~/components/StatusNotice.vue'

describe('StatusNotice', () => {
  it('uses warning styling by default', async () => {
    const wrapper = await mountSuspended(StatusNotice, {
      slots: { default: () => 'Degraded upstream' },
    })

    expect(wrapper.attributes('role')).toBe('status')
    expect(wrapper.classes()).toContain('border-[var(--ui-warning)]/35')
    expect(wrapper.html()).toContain('text-[var(--ui-warning)]')
  })

  it('uses hairline border and toned icon when tone is neutral', async () => {
    const wrapper = await mountSuspended(StatusNotice, {
      props: { tone: 'neutral' },
      slots: { default: () => 'Precedence note' },
    })

    expect(wrapper.attributes('role')).toBe('status')
    expect(wrapper.classes()).toContain('border-[var(--ui-border-accented)]')
    expect(wrapper.classes()).not.toContain('border-[var(--ui-warning)]/35')
    expect(wrapper.html()).toContain('text-[var(--ui-text-toned)]')
    expect(wrapper.html()).not.toContain('text-[var(--ui-warning)]')
  })
})
