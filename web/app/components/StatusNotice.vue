<script setup lang="ts">
withDefaults(
  defineProps<{
    role?: 'status' | 'alert'
    icon?: string
    tone?: 'neutral' | 'warning'
  }>(),
  {
    role: 'status',
    icon: 'i-lucide-triangle-alert',
    tone: 'warning',
  },
)
</script>

<template>
  <div
    :role="role"
    class="flex items-start gap-3 rounded-[var(--label-radius)] border bg-[var(--gallery-elevated)] px-4 py-3 text-sm text-[var(--label-bg)]"
    :class="tone === 'neutral' ? 'border-[var(--ui-border-accented)]' : 'border-[var(--ui-warning)]/35'"
  >
    <UIcon
      :name="icon"
      class="mt-0.5 size-4 shrink-0"
      :class="tone === 'neutral' ? 'text-[var(--ui-text-toned)]' : 'text-[var(--ui-warning)]'"
      aria-hidden="true"
    />
    <slot />
  </div>
</template>
