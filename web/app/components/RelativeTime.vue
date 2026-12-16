<script setup lang="ts">
const props = defineProps<{ at: string }>()

const relative = computed(() => formatRelative(props.at))
const absolute = computed(() => formatAbsolute(props.at))
</script>

<template>
  <time :datetime="at" :title="absolute">{{ relative }}</time>
</template>
