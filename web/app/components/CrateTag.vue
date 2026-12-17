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
    class="block rounded-[2px] bg-[var(--label-bg)] px-3 py-2.5 text-[var(--label-ink)] transition-colors duration-150 hover:bg-[var(--label-bg-hover)] focus-visible:outline-2 focus-visible:outline-[var(--ui-warning)] focus-visible:outline-offset-2"
  >
    <div class="truncate text-sm font-bold text-[var(--label-ink)]">{{ crate.name }}</div>
    <div class="mt-0.5 truncate text-xs text-[var(--label-muted)] tabular-nums">{{ versionLine }}</div>
    <div
      class="mt-2 truncate border-t border-[var(--label-rule)] pt-1.5 text-[11px] tabular-nums"
      :class="permanent ? 'font-semibold text-[var(--label-patina)]' : 'text-[var(--label-subtle)]'"
    >
      {{ creditLine }}
    </div>
  </NuxtLink>
</template>
