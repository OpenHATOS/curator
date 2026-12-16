<script setup lang="ts">
import type { PageCrateSummary, Repo } from '~/types'

const PER_PAGE = 20
const SEARCH_DEBOUNCE_MS = 300

const route = useRoute()
const router = useRouter()
const api = useApi()
const toastError = useToastError()

function fromQuery(key: string): string {
  const value = route.query[key]
  return typeof value === 'string' ? value : ''
}

// The filters live in the URL, so a link such as /crates?repo=private opens filtered.
const q = ref(fromQuery('q'))
const repo = ref(fromQuery('repo'))
const page = ref(Math.max(1, Number.parseInt(fromQuery('page'), 10) || 1))
const searchText = ref(q.value)

const repos = ref<Repo[]>([])
const items = ref<PageCrateSummary['items']>([])
const total = ref(0)
const loading = ref(true)
const failed = ref(false)

const pageCount = computed(() => Math.max(1, Math.ceil(total.value / PER_PAGE)))

let searchTimer: ReturnType<typeof setTimeout> | undefined
watch(searchText, (value) => {
  clearTimeout(searchTimer)
  searchTimer = setTimeout(() => {
    q.value = value.trim()
    page.value = 1
  }, SEARCH_DEBOUNCE_MS)
})

onBeforeUnmount(() => clearTimeout(searchTimer))

// Bumped on every load, so a slow reply for old filters cannot overwrite newer results.
let generation = 0

async function load() {
  const current = ++generation
  loading.value = true
  failed.value = false
  try {
    const params = new URLSearchParams({ page: String(page.value), per_page: String(PER_PAGE) })
    if (q.value) params.set('q', q.value)
    if (repo.value) params.set('repo', repo.value)
    const result = await api.get<PageCrateSummary>(`/api/v1/admin/crates?${params}`)
    if (current !== generation) return
    items.value = result.items
    total.value = result.total
  } catch (err) {
    if (current === generation) {
      failed.value = true
      toastError(err)
    }
  } finally {
    if (current === generation) loading.value = false
  }
}

async function loadRepos() {
  try {
    repos.value = await api.get<Repo[]>('/api/v1/admin/repos')
  } catch (err) {
    toastError(err)
  }
}

function syncUrl() {
  const query: Record<string, string> = {}
  if (q.value) query.q = q.value
  if (repo.value) query.repo = repo.value
  if (page.value > 1) query.page = String(page.value)
  router.replace({ query })
}

watch([q, repo, page], () => {
  syncUrl()
  load()
})

// Virtual repos hold no crates of their own, so the browser lists only the others.
const repoOptions = computed(() => repos.value.filter((entry) => entry.kind !== 'virtual'))

onMounted(() => {
  loadRepos()
  load()
})

function crateHref(crate: PageCrateSummary['items'][number]): string {
  return `/crates/${encodeURIComponent(crate.repo)}/${encodeURIComponent(crate.name)}`
}
</script>

<template>
  <div class="flex flex-col gap-6">
    <h1 class="text-2xl font-semibold">Crates</h1>

    <form class="flex flex-wrap items-end gap-4" role="search" @submit.prevent>
      <label class="flex min-w-64 flex-1 flex-col gap-1.5">
        <span class="text-sm text-muted">Search crate names</span>
        <input
          v-model="searchText"
          name="q"
          type="search"
          autocomplete="off"
          class="rounded-md border border-default bg-default px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-primary"
        >
      </label>
      <label class="flex flex-col gap-1.5">
        <span class="text-sm text-muted">Repository</span>
        <select
          v-model="repo"
          name="repo"
          class="rounded-md border border-default bg-default px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-primary"
          @change="page = 1"
        >
          <option value="">All repositories</option>
          <option v-for="entry in repoOptions" :key="entry.name" :value="entry.name">
            {{ entry.name }}
          </option>
        </select>
      </label>
    </form>

    <p v-if="loading && items.length === 0" class="text-muted">Loading…</p>
    <p v-else-if="failed && items.length === 0" class="text-error">The crates could not be loaded.</p>
    <p v-else-if="!loading && items.length === 0" class="text-muted">No crates match.</p>

    <div v-else class="overflow-x-auto">
      <table class="w-full text-left text-sm">
        <caption class="sr-only">Crates, by repository and name</caption>
        <thead class="text-muted">
          <tr>
            <th scope="col" class="py-2 pr-4 font-medium">Repository</th>
            <th scope="col" class="py-2 pr-4 font-medium">Name</th>
            <th scope="col" class="py-2 pr-4 font-medium">Latest</th>
            <th scope="col" class="py-2 font-medium">Versions</th>
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="crate in items"
            :key="`${crate.repo}/${crate.name}`"
            class="border-t border-default"
          >
            <td class="py-3 pr-4 text-muted">{{ crate.repo }}</td>
            <td class="py-3 pr-4">
              <NuxtLink
                :to="crateHref(crate)"
                class="font-medium hover:underline focus-visible:ring-2 focus-visible:ring-primary"
              >
                {{ crate.name }}
              </NuxtLink>
            </td>
            <td class="py-3 pr-4 font-mono">{{ crate.latest ?? '—' }}</td>
            <td class="py-3">{{ crate.versions }}</td>
          </tr>
        </tbody>
      </table>
    </div>

    <nav aria-label="Pages" class="flex items-center gap-3 text-sm">
      <UButton
        label="Previous"
        variant="outline"
        color="neutral"
        :disabled="page <= 1"
        @click="page -= 1"
      />
      <span class="text-muted">Page {{ page }} of {{ pageCount }}</span>
      <UButton
        label="Next"
        variant="outline"
        color="neutral"
        :disabled="page >= pageCount"
        @click="page += 1"
      />
    </nav>
  </div>
</template>
