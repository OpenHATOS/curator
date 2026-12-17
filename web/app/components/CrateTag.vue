<script setup lang="ts">
import type { CrateSummary } from '~/types'

const props = withDefaults(
  defineProps<{
    crate: CrateSummary
    creditLine: string
    permanent?: boolean
  }>(),
  {
    permanent: false,
  },
)

const href = computed(
  () => `/crates/${encodeURIComponent(props.crate.repo)}/${encodeURIComponent(props.crate.name)}`,
)

const versionLine = computed(() => {
  const count = props.crate.versions
  const suffix = count === 1 ? '1 version' : `${count.toLocaleString()} versions`
  return props.crate.latest ? `${props.crate.latest} · ${suffix}` : suffix
})
</script>

<template>
  <NuxtLink
    :to="href"
    class="block rounded-[2px] bg-[#e8ecf0] px-3 py-2.5 text-[#0f141b] transition-colors duration-150 hover:bg-[#f1f4f7] focus-visible:outline-2 focus-visible:outline-[#d9a441] focus-visible:outline-offset-2"
  >
    <div class="truncate text-sm font-bold text-[#0f141b]">{{ crate.name }}</div>
    <div class="mt-0.5 truncate text-xs text-[#39424e] tabular-nums">{{ versionLine }}</div>
    <div
      class="mt-2 truncate border-t border-[#c5ccd4] pt-1.5 text-[11px] tabular-nums"
      :class="permanent ? 'font-semibold text-[#196157]' : 'text-[#4d5764]'"
    >
      {{ creditLine }}
    </div>
  </NuxtLink>
</template>
