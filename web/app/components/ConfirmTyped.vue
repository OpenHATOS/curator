<script setup lang="ts">
// A confirm modal for destructive actions. The confirm button stays disabled until
// the user types `expected` exactly. Cancel and Escape close it and emit only `cancel`.
const props = withDefaults(
  defineProps<{
    title: string
    message: string
    expected: string
    confirmLabel?: string
    loading?: boolean
  }>(),
  { confirmLabel: 'Confirm', loading: false },
)

const emit = defineEmits<{ confirm: []; cancel: [] }>()
const open = defineModel<boolean>('open', { default: false })

const typed = ref('')
const inputId = useId()
const matches = computed(() => props.expected !== '' && typed.value === props.expected)

// Each opening starts with an empty field, so a previous attempt cannot carry over.
watch(open, (isOpen) => {
  if (isOpen) typed.value = ''
})

function confirm() {
  if (matches.value && !props.loading) emit('confirm')
}

function cancel() {
  open.value = false
  emit('cancel')
}

// Escape and the overlay close the modal through this event. It is the same as Cancel.
function onOpenUpdate(value: boolean) {
  if (!value) cancel()
}
</script>

<template>
  <UModal :open="open" :title="title" @update:open="onOpenUpdate">
    <template #body>
      <form class="flex flex-col gap-4" @submit.prevent="confirm">
        <p class="text-sm text-[var(--ui-text)]">{{ message }}</p>
        <div class="flex flex-col gap-1.5">
          <label :for="inputId" class="text-sm text-[var(--ui-text)]">Type <strong class="text-[var(--ui-text-highlighted)]">{{ expected }}</strong> to confirm</label>
          <input
            :id="inputId"
            v-model="typed"
            name="confirm"
            type="text"
            autocomplete="off"
            spellcheck="false"
            class="h-9 rounded-md border border-[var(--gallery-border-strong)] bg-[var(--gallery-wall)] px-3 font-mono text-sm text-[var(--ui-text-highlighted)] focus:border-[var(--ui-warning)] focus:outline-none"
          >
        </div>
      </form>
    </template>
    <template #footer>
      <div class="flex w-full justify-end gap-2">
        <UButton label="Cancel" variant="ghost" color="neutral" @click="cancel" />
        <UButton
          :label="confirmLabel"
          color="error"
          :disabled="!matches"
          :loading="loading"
          @click="confirm"
        />
      </div>
    </template>
  </UModal>
</template>
