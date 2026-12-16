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
  <div class="flex flex-col gap-6">
    <h1 class="text-2xl font-semibold">Audit log</h1>

    <form class="flex flex-wrap items-end gap-3" novalidate @submit.prevent="applyFilter">
      <UFormField label="Action" name="action" help="Shows only entries with this action, such as token.create.">
        <UInput v-model="actionInput" name="action" autocomplete="off" spellcheck="false" />
      </UFormField>
      <UButton type="submit" label="Apply" variant="outline" color="neutral" />
    </form>

    <p v-if="loading && entries.length === 0" class="text-muted">Loading…</p>
    <p v-else-if="failed && entries.length === 0" class="text-error">The audit log could not be loaded.</p>
    <p v-else-if="entries.length === 0" class="text-muted">No entries.</p>

    <div v-else class="overflow-x-auto">
      <table class="w-full text-left text-sm">
        <caption class="sr-only">Audit entries, newest first</caption>
        <thead class="text-muted">
          <tr>
            <th scope="col" class="py-2 pr-4 font-medium">When</th>
            <th scope="col" class="py-2 pr-4 font-medium">Actor</th>
            <th scope="col" class="py-2 pr-4 font-medium">Action</th>
            <th scope="col" class="py-2 pr-4 font-medium">Target</th>
            <th scope="col" class="py-2 font-medium"><span class="sr-only">Details</span></th>
          </tr>
        </thead>
        <tbody>
          <template v-for="entry in entries" :key="entry.id">
            <tr class="border-t border-default">
              <td class="py-2 pr-4 whitespace-nowrap"><RelativeTime :at="entry.at" /></td>
              <td class="py-2 pr-4">{{ entry.actor }}</td>
              <td class="py-2 pr-4 font-mono">{{ entry.action }}</td>
              <td class="py-2 pr-4 break-all">{{ entry.target }}</td>
              <td class="py-2 text-right">
                <button
                  type="button"
                  class="rounded-md px-2 py-1 text-primary hover:underline focus-visible:ring-2 focus-visible:ring-primary"
                  :aria-expanded="expanded.has(entry.id)"
                  :aria-controls="`audit-details-${entry.id}`"
                  :aria-label="`${expanded.has(entry.id) ? 'Hide' : 'Show'} details for entry ${entry.id}`"
                  @click="toggle(entry.id)"
                >
                  {{ expanded.has(entry.id) ? 'Hide' : 'Show' }}
                </button>
              </td>
            </tr>
            <tr v-if="expanded.has(entry.id)" :id="`audit-details-${entry.id}`" class="bg-elevated">
              <td colspan="5" class="p-4">
                <pre class="overflow-x-auto text-xs">{{ JSON.stringify(entry.details, null, 2) }}</pre>
              </td>
            </tr>
          </template>
        </tbody>
      </table>
    </div>

    <nav aria-label="Pages" class="flex items-center justify-between gap-4">
      <UButton
        label="Previous"
        variant="outline"
        color="neutral"
        :disabled="page <= 1 || loading"
        @click="go(-1)"
      />
      <p class="text-sm text-muted" aria-live="polite">Page {{ page }} of {{ pageCount }}</p>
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
