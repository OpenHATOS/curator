<script setup lang="ts">
import { ApiError } from '~/composables/useApi'
import type { AuditEntry, PageAuditEntry, Stats } from '~/types'

const api = useApi()
const toastError = useToastError()
const { isOwner, load: loadMe } = useMe()

const stats = ref<Stats | null>(null)
const audit = ref<AuditEntry[]>([])
const loading = ref(true)
const failed = ref(false)

async function loadAuditIfOwner(): Promise<PageAuditEntry | null> {
  if (!isOwner.value) return null
  try {
    return await api.get<PageAuditEntry>('/api/v1/admin/audit?per_page=10')
  } catch (err) {
    if (!(err instanceof ApiError && err.status === 403 && !isOwner.value)) {
      toastError(err)
    }
    return null
  }
}

async function load() {
  loading.value = true
  failed.value = false
  try {
    await loadMe()
    const [nextStats, page] = await Promise.all([
      api.get<Stats>('/api/v1/admin/stats'),
      loadAuditIfOwner(),
    ])
    stats.value = nextStats
    audit.value = page?.items ?? []
  } catch (err) {
    failed.value = true
    toastError(err)
  } finally {
    loading.value = false
  }
}

onMounted(load)

const counts = computed(() => {
  if (!stats.value) return []
  return [
    { label: 'Repositories', value: stats.value.repos.toLocaleString() },
    { label: 'Crates', value: stats.value.crates.toLocaleString() },
    { label: 'Versions', value: stats.value.versions.toLocaleString() },
  ]
})
</script>

<template>
  <div class="flex flex-col gap-6">
    <h1 class="text-2xl font-semibold">Dashboard</h1>

    <p v-if="loading && !stats" class="text-muted">Loading…</p>
    <p v-else-if="failed && !stats" class="text-error">The dashboard could not be loaded.</p>

    <template v-if="stats">
      <div class="grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
        <UCard v-for="count in counts" :key="count.label">
          <p class="text-sm text-muted">{{ count.label }}</p>
          <p class="text-2xl font-semibold">{{ count.value }}</p>
        </UCard>
        <UCard>
          <p class="text-sm text-muted">Cached blobs</p>
          <p class="text-2xl font-semibold">{{ formatBytes(stats.blob_bytes) }}</p>
          <p class="text-sm text-muted">{{ stats.cached_blobs.toLocaleString() }} blobs</p>
        </UCard>
      </div>

      <UCard>
        <template #header>
          <h2 class="font-semibold">Upstream health</h2>
        </template>
        <ul v-if="stats.upstreams.length > 0" class="flex flex-col gap-3">
          <li v-for="upstream in stats.upstreams" :key="upstream.repo" class="flex flex-col gap-1">
            <div class="flex items-center gap-2">
              <span
                class="size-2.5 shrink-0 rounded-full"
                :class="upstream.ok ? 'bg-success' : 'bg-error'"
                aria-hidden="true"
              />
              <NuxtLink
                :to="`/repos/${encodeURIComponent(upstream.repo)}`"
                class="font-medium hover:underline focus-visible:ring-2 focus-visible:ring-primary"
              >
                {{ upstream.repo }}
              </NuxtLink>
              <span class="text-sm text-muted">{{ upstream.ok ? 'Healthy' : 'Failing' }}</span>
            </div>
            <p v-if="upstream.last_error" class="text-sm text-error">{{ upstream.last_error }}</p>
            <p class="text-sm text-muted">
              <template v-if="upstream.last_checked_at">
                Last checked <RelativeTime :at="upstream.last_checked_at" />
              </template>
              <template v-else>Not checked yet</template>
            </p>
          </li>
        </ul>
        <p v-else class="text-sm text-muted">No remote repositories.</p>
      </UCard>

      <UCard v-if="isOwner">
        <template #header>
          <h2 class="font-semibold">Recent activity</h2>
        </template>
        <table v-if="audit.length > 0" class="w-full text-left text-sm">
          <caption class="sr-only">The ten most recent audit entries</caption>
          <thead class="text-muted">
            <tr>
              <th scope="col" class="py-2 pr-4 font-medium">When</th>
              <th scope="col" class="py-2 pr-4 font-medium">Actor</th>
              <th scope="col" class="py-2 pr-4 font-medium">Action</th>
              <th scope="col" class="py-2 font-medium">Target</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="entry in audit" :key="entry.id" class="border-t border-default">
              <td class="py-2 pr-4 whitespace-nowrap"><RelativeTime :at="entry.at" /></td>
              <td class="py-2 pr-4">{{ entry.actor }}</td>
              <td class="py-2 pr-4 font-mono">{{ entry.action }}</td>
              <td class="py-2">{{ entry.target }}</td>
            </tr>
          </tbody>
        </table>
        <p v-else class="text-sm text-muted">No activity yet.</p>
      </UCard>
    </template>
  </div>
</template>
