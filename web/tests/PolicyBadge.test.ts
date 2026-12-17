import { describe, it, expect } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import PolicyBadge from '~/components/PolicyBadge.vue'
import type { ReasonView } from '~/types'

const unmaintained: ReasonView = {
  rule: 'unmaintained',
  message: 'serde_yaml 0.9.34 is unmaintained',
  advisory_id: 'RUSTSEC-2024-0320',
  url: 'https://rustsec.org/advisories/RUSTSEC-2024-0320',
  used_fallback_date: false,
}

const immature: ReasonView = {
  rule: 'immature',
  message: 'published 1 day ago',
  used_fallback_date: false,
}

describe('PolicyBadge', () => {
  it('renders blocked state with reasons', async () => {
    const wrapper = await mountSuspended(PolicyBadge, {
      props: { policy: 'blocked', blockedReasons: [unmaintained] },
    })

    expect(wrapper.text()).toContain('blocked')
    expect(wrapper.text()).toContain('RUSTSEC-2024-0320')
    expect(wrapper.text()).toContain('serde_yaml 0.9.34 is unmaintained')

    // The reasons are linked to the focusable trigger, so keyboard users hear them too.
    const trigger = wrapper.get('button')
    const tooltipId = trigger.attributes('aria-describedby')
    expect(tooltipId).toBeTruthy()
    const tooltip = wrapper.get(`[id="${tooltipId}"]`)
    expect(tooltip.attributes('role')).toBe('tooltip')
    expect(tooltip.text()).toContain('serde_yaml 0.9.34 is unmaintained')
  })

  it('renders dry-run and waived states', async () => {
    const dryRun = await mountSuspended(PolicyBadge, {
      props: { policy: 'dry_run', dryRunReasons: [immature] },
    })
    expect(dryRun.text()).toContain('dry run')
    expect(dryRun.text()).toContain('published 1 day ago')
    expect(dryRun.text()).not.toContain('blocked')

    const waived = await mountSuspended(PolicyBadge, {
      props: { policy: 'waived', waivedReasons: [unmaintained] },
    })
    expect(waived.text()).toContain('waived')
    expect(waived.text()).toContain('RUSTSEC-2024-0320')
    expect(waived.text()).not.toContain('blocked')
  })

  it('says when a reason used the first-seen date in place of an unknown publish date', async () => {
    const wrapper = await mountSuspended(PolicyBadge, {
      props: {
        policy: 'blocked',
        blockedReasons: [{ ...immature, rule: 'immature', used_fallback_date: true }],
      },
    })
    expect(wrapper.text()).toContain('stands in for it')
  })

  it('renders nothing for an allowed version or a local repo', async () => {
    const allowed = await mountSuspended(PolicyBadge, { props: { policy: 'allowed' } })
    expect(allowed.find('button').exists()).toBe(false)

    const local = await mountSuspended(PolicyBadge, { props: { policy: null } })
    expect(local.find('button').exists()).toBe(false)
  })
})
