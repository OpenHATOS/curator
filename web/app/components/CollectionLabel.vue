<script setup lang="ts">
export type CollectionState = 'healthy' | 'degraded' | 'refusing'

const NuxtLinkComponent = resolveComponent('NuxtLink')

const props = withDefaults(
  defineProps<{
    title: string
    kindLine: string
    creditLine: string
    to?: string
    state?: CollectionState
    stateLabel?: string
    permanent?: boolean
    compact?: boolean
  }>(),
  {
    to: undefined,
    state: undefined,
    stateLabel: undefined,
    permanent: false,
    compact: false,
  },
)

const stateDotClass = computed(() => {
  if (props.state === 'degraded') {
    return 'bg-[#d9a441] shadow-[0_0_0_4px_rgba(217,164,65,0.25)]'
  }
  if (props.state === 'refusing') {
    return 'bg-[var(--label-red)] shadow-[0_0_0_4px_rgba(185,28,28,0.22)]'
  }
  return 'bg-[#4f9a8f]'
})

const labelOutlineClass = computed(() => {
  if (props.state === 'degraded') {
    return 'outline-2 outline-[#d9a441] outline-offset-[3px]'
  }
  if (props.state === 'refusing') {
    return 'outline-2 outline-[var(--ui-error)] outline-offset-[3px]'
  }
  return ''
})

const defaultStateWord = computed(() => {
  if (props.state === 'degraded') return 'Degraded — serving from cache'
  if (props.state === 'refusing') return 'Refusing requests'
  return 'Healthy'
})
</script>

<template>
  <component
    :is="to ? NuxtLinkComponent : 'div'"
    :to="to"
    class="group relative block rounded-[2px] bg-[#e8ecf0] text-[#0f141b] transition-colors duration-150"
    :class="[
      compact ? 'px-3.5 py-2.5' : 'px-4.5 py-4',
      to ? 'hover:bg-[#f1f4f7] focus-visible:outline-2 focus-visible:outline-[#d9a441] focus-visible:outline-offset-2' : '',
      labelOutlineClass,
    ]"
  >
    <span
      v-if="state"
      class="absolute top-3.5 right-4 size-[9px] rounded-full"
      :class="stateDotClass"
      :title="stateLabel || defaultStateWord"
    >
      <span class="sr-only">{{ stateLabel || defaultStateWord }}</span>
    </span>

    <div class="pr-6">
      <div
        class="font-bold tracking-[-0.01em] text-[#0f141b] break-words"
        :class="compact ? 'text-sm leading-snug' : 'text-[1.1875rem] leading-tight'"
      >
        {{ title }}
      </div>
      <div
        class="text-[#39424e] tabular-nums"
        :class="compact ? 'mt-0.5 text-xs' : 'mt-1 text-[0.8125rem]'"
      >
        {{ kindLine }}
      </div>
      <div
        v-if="stateLabel"
        class="mt-1 text-xs tabular-nums"
        :class="
          state === 'refusing'
            ? 'font-medium text-[#b91c1c]'
            : state === 'degraded'
              ? 'font-medium text-[#855216]'
              : 'text-[#4d5764]'
        "
      >
        {{ stateLabel }}
      </div>
    </div>

    <div
      class="border-t border-[#c5ccd4] tabular-nums"
      :class="[
        compact ? 'mt-2 pt-1.5 text-[11px]' : 'mt-3 pt-2 text-xs',
        permanent ? 'font-semibold text-[#196157]' : 'text-[#4d5764]',
      ]"
    >
      {{ creditLine }}
    </div>
  </component>
</template>
