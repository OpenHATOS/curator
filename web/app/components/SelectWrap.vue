<template>
  <div class="relative">
    <slot />
    <UIcon
      name="i-lucide-chevron-down"
      class="pointer-events-none absolute top-1/2 right-2.5 size-4 -translate-y-1/2 text-[#8c9aa9]"
      aria-hidden="true"
    />
  </div>
</template>
