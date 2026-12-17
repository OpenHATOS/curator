<script setup lang="ts">
// The policy state of one cached version, with the reasons behind it. The reasons
// show on hover, and on keyboard focus through the trigger button, which the tooltip
// names with aria-describedby. Nothing is shown for an allowed version or a local repo.
import type { PolicyState, ReasonView } from '~/types'

const props = withDefaults(
  defineProps<{
    policy?: PolicyState | null
    blockedReasons?: ReasonView[]
    dryRunReasons?: ReasonView[]
    waivedReasons?: ReasonView[]
  }>(),
  {
    policy: null,
    blockedReasons: () => [],
    dryRunReasons: () => [],
    waivedReasons: () => [],
  },
)

const tooltipId = useId()

interface Shown {
  label: string
  color: 'error' | 'neutral'
  reasons: ReasonView[]
}

const shown = computed<Shown | null>(() => {
  if (props.policy === 'blocked') {
    return { label: 'blocked', color: 'error', reasons: props.blockedReasons }
  }
  if (props.policy === 'dry_run') {
    return { label: 'dry run', color: 'neutral', reasons: props.dryRunReasons }
  }
  if (props.policy === 'waived') {
    return { label: 'waived', color: 'neutral', reasons: props.waivedReasons }
  }
  return null
})
</script>

<template>
  <span v-if="shown" class="group relative inline-flex align-middle">
    <button
      type="button"
      class="inline-flex rounded-sm focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ui-warning)]"
      :aria-describedby="tooltipId"
    >
      <UBadge :label="shown.label" :color="shown.color" variant="subtle" />
    </button>
    <span
      :id="tooltipId"
      role="tooltip"
      class="absolute top-full left-0 z-20 mt-1.5 hidden w-80 max-w-[80vw] flex-col gap-2.5 rounded-md border border-[var(--gallery-border-strong)] bg-[var(--gallery-elevated)] p-3 text-xs text-[var(--ui-text)] group-hover:flex group-focus-within:flex"
    >
      <span v-for="(reason, index) in shown.reasons" :key="index" class="flex flex-col gap-0.5">
        <span class="font-mono text-[var(--ui-text-highlighted)] break-all">
          {{ reason.rule }}<template v-if="reason.advisory_id"> · {{ reason.advisory_id }}</template>
        </span>
        <span>{{ reason.message }}</span>
        <span v-if="reason.used_fallback_date" class="text-[var(--ui-text-muted)]">
          The publish date is unknown, so the date this curator first saw the version stands in for it.
        </span>
        <a
          v-if="reason.url"
          :href="reason.url"
          target="_blank"
          rel="noopener noreferrer"
          class="break-all text-[var(--ui-text-toned)] underline-offset-[3px] hover:text-[var(--ui-text-highlighted)] hover:underline"
        >
          {{ reason.url }}
        </a>
      </span>
    </span>
  </span>
</template>
