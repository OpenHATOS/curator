<script setup lang="ts">
import type { AuditEntry, PageAuditEntry } from '~/types'

const PER_PAGE = 20

const api = useApi()
const toastError = useToastError()

const entries = ref<AuditEntry[]>([])
const total = ref(0)
const page = ref(1)
const actionInput = ref('')
const action = ref('')
const expanded = ref(new Set<number>())
const loading = ref(true)
const failed = ref(false)

const pageCount = computed(() => Math.max(1, Math.ceil(total.value / PER_PAGE)))

// Bumped on every load, so a reply for a filter or page the user has left is ignored.
let generation = 0

async function load() {
  const current = ++generation
  loading.value = true
  failed.value = false
  const params = new URLSearchParams({ page: String(page.value), per_page: String(PER_PAGE) })
  if (action.value !== '') params.set('action', action.value)
  try {
    const result = await api.get<PageAuditEntry>(`/api/v1/admin/audit?${params.toString()}`)
    if (current !== generation) return
    entries.value = result.items
    total.value = result.total
    expanded.value = new Set()
  } catch (err) {
    if (current !== generation) return
    failed.value = true
    toastError(err)
  } finally {
    if (current === generation) loading.value = false
  }
}

onMounted(load)

function applyFilter() {
  action.value = actionInput.value.trim()
  page.value = 1
  load()
}

function go(delta: number) {
  page.value += delta
  load()
}

function toggle(id: number) {
  const next = new Set(expanded.value)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  expanded.value = next
}
</script>

<template>
  <div class="flex w-full min-w-0 max-w-6xl flex-col gap-6">
    <div>
      <h1>Audit log</h1>
      <p class="mt-1 text-sm text-[var(--ui-text-muted)]">
        Administrative and token actions recorded by curator, newest first.
      </p>
    </div>

    <form class="rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] p-4" novalidate @submit.prevent="applyFilter">
      <UFormField label="Action" name="action" class="min-w-0 max-w-full" help="Shows only entries with this action, such as token.create.">
        <div class="flex flex-wrap items-center gap-3">
          <UInput v-model="actionInput" name="action" class="min-w-0 flex-1 sm:max-w-xs" autocomplete="off" spellcheck="false" />
          <UButton type="submit" label="Apply" variant="outline" color="neutral" />
        </div>
      </UFormField>
    </form>

    <p v-if="loading && entries.length === 0" class="text-sm text-[var(--ui-text-muted)]">Loading…</p>
    <p v-else-if="failed && entries.length === 0" class="text-sm text-[var(--ui-error)]">
      The audit log could not be loaded.
    </p>
    <p v-else-if="entries.length === 0" class="rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] px-4 py-4 text-sm text-[var(--ui-text-muted)]">
      No entries.
    </p>

    <div v-else class="relative w-full min-w-0 overflow-x-auto rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)]">
      <table class="w-full text-left text-sm">
        <caption class="sr-only">Audit entries, newest first</caption>
        <thead class="border-b border-[var(--gallery-border)] text-xs text-[var(--ui-text-muted)]">
          <tr>
            <th scope="col" class="px-4 py-2.5 font-medium">When</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Actor</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Action</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Target</th>
            <th scope="col" class="px-4 py-2.5 text-right font-medium"><span class="sr-only">Details</span></th>
          </tr>
        </thead>
        <tbody class="divide-y divide-[var(--gallery-border)]">
          <template v-for="entry in entries" :key="entry.id">
            <tr class="hover:bg-[var(--gallery-elevated)]/40">
              <td class="px-4 py-2.5 whitespace-nowrap text-[var(--ui-text-toned)]"><RelativeTime :at="entry.at" /></td>
              <td class="px-4 py-2.5 text-[var(--ui-text-highlighted)]">{{ entry.actor }}</td>
              <td class="px-4 py-2.5 font-mono text-xs text-[var(--ui-text)]">{{ entry.action }}</td>
              <td class="px-4 py-2.5 text-[var(--ui-text)] break-all">{{ entry.target }}</td>
              <td class="px-4 py-2.5 text-right">
                <button
                  type="button"
                  class="rounded-sm px-2 py-1 text-xs font-medium text-[var(--ui-text)] hover:text-[var(--ui-text-highlighted)] hover:underline"
                  :aria-expanded="expanded.has(entry.id)"
                  :aria-controls="`audit-details-${entry.id}`"
                  :aria-label="`${expanded.has(entry.id) ? 'Hide' : 'Show'} details for entry ${entry.id}`"
                  @click="toggle(entry.id)"
                >
                  {{ expanded.has(entry.id) ? 'Hide' : 'Show' }}
                </button>
              </td>
            </tr>
            <tr v-if="expanded.has(entry.id)" :id="`audit-details-${entry.id}`" class="bg-[var(--gallery-chrome)]">
              <td colspan="5" class="px-4 py-3">
                <pre class="overflow-x-auto font-mono text-xs text-[var(--ui-text)]">{{ JSON.stringify(entry.details, null, 2) }}</pre>
              </td>
            </tr>
          </template>
        </tbody>
      </table>
    </div>

    <nav aria-label="Pages" class="flex flex-wrap items-center justify-between gap-4 text-sm">
      <UButton
        label="Previous"
        variant="outline"
        color="neutral"
        :disabled="page <= 1 || loading"
        @click="go(-1)"
      />
      <p class="text-[var(--ui-text-muted)] tabular-nums" aria-live="polite">Page {{ page }} of {{ pageCount }}</p>
      <UButton
        label="Next"
        variant="outline"
        color="neutral"
        :disabled="page >= pageCount || loading"
        @click="go(1)"
      />
    </nav>
  </div>
</template>
