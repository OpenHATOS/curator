import { describe, it, expect, afterEach, vi } from 'vitest'
import { nextTick } from 'vue'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import ConfirmTyped from '~/components/ConfirmTyped.vue'

// The modal renders into a portal on document.body, so these helpers search the document.
function dialog(): HTMLElement {
  const found = document.querySelector<HTMLElement>('[role="dialog"]')
  if (!found) throw new Error('no dialog rendered')
  return found
}

function field(): HTMLInputElement {
  return dialog().querySelector<HTMLInputElement>('input') as HTMLInputElement
}

function button(label: string): HTMLButtonElement | undefined {
  return [...dialog().querySelectorAll<HTMLButtonElement>('button')].find(
    (item) => item.textContent?.trim() === label,
  )
}

function type(value: string) {
  const input = field()
  input.value = value
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

const mounted: { unmount: () => void }[] = []

async function mountOpen(expected = 'serde') {
  const wrapper = await mountSuspended(ConfirmTyped, {
    props: {
      open: true,
      title: 'Release name?',
      message: 'Release serde from private.',
      expected,
      confirmLabel: 'Release name',
      'onUpdate:open': (value: boolean) => wrapper.setProps({ open: value }),
    },
  })
  mounted.push(wrapper)
  await vi.waitFor(() => expect(document.querySelector('[role="dialog"]')).not.toBeNull())
  return wrapper
}

afterEach(() => {
  for (const wrapper of mounted.splice(0)) wrapper.unmount()
})

describe('ConfirmTyped', () => {
  it('confirm_disabled_until_exact_match', async () => {
    await mountOpen('serde')

    expect(button('Release name')?.disabled).toBe(true)
    type('serd')
    await nextTick()
    expect(button('Release name')?.disabled).toBe(true)
    type('Serde')
    await nextTick()
    expect(button('Release name')?.disabled).toBe(true)
    type('serde')
    await nextTick()
    expect(button('Release name')?.disabled).toBe(false)
  })

  it('confirm_emits_confirm_only_when_matched', async () => {
    const wrapper = await mountOpen('serde')

    type('serde')
    await nextTick()
    button('Release name')!.click()

    expect(wrapper.emitted('confirm')).toHaveLength(1)
    expect(wrapper.emitted('cancel')).toBeUndefined()
  })

  it('cancel_emits_cancel_only', async () => {
    const wrapper = await mountOpen('serde')

    type('serde')
    await nextTick()
    button('Cancel')!.click()

    expect(wrapper.emitted('cancel')).toHaveLength(1)
    expect(wrapper.emitted('confirm')).toBeUndefined()
  })

  it('escape_emits_cancel_only', async () => {
    const wrapper = await mountOpen('serde')

    dialog().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))

    await vi.waitFor(() => expect(wrapper.emitted('cancel')).toHaveLength(1))
    expect(wrapper.emitted('confirm')).toBeUndefined()
  })

  it('input_clears_on_each_open', async () => {
    const wrapper = await mountOpen('serde')
    type('serde')
    await nextTick()

    await wrapper.setProps({ open: false })
    await wrapper.setProps({ open: true })

    await vi.waitFor(() => expect(field().value).toBe(''))
    expect(button('Release name')?.disabled).toBe(true)
  })
})
