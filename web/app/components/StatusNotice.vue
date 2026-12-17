<script setup lang="ts">
withDefaults(
  defineProps<{
    role?: 'status' | 'alert'
    icon?: string
  }>(),
  {
    role: 'status',
    icon: 'i-lucide-triangle-alert',
  },
)
</script>

<template>
  <div
    :role="role"
    class="flex items-start gap-3 rounded-[var(--label-radius)] border border-[var(--ui-warning)]/35 bg-[var(--gallery-elevated)] px-4 py-3 text-sm text-[var(--label-bg)]"
  >
    <UIcon
      :name="icon"
      class="mt-0.5 size-4 shrink-0 text-[var(--ui-warning)]"
      aria-hidden="true"
    />
    <slot />
  </div>
</template>
