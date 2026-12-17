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
    const trimmed = value.trim()
    if (trimmed !== q.value) {
      q.value = trimmed
      page.value = 1
    }
  }, SEARCH_DEBOUNCE_MS)
})

watch(
  () => route.query.q,
  (value) => {
    const next = typeof value === 'string' ? value : ''
    if (next !== q.value) {
      clearTimeout(searchTimer)
      searchText.value = next
      q.value = next
      page.value = 1
    }
  },
)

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

function isLocalRepo(repoName: string): boolean {
  return repos.value.find((entry) => entry.name === repoName)?.kind === 'local'
}
</script>

<template>
  <div class="flex w-full min-w-0 max-w-6xl flex-col gap-6">
    <div>
      <h1>Crates</h1>
      <p class="mt-1 text-sm text-[var(--ui-text-muted)]">
        Every crate stored or cached across your collections, with the source that holds it.
      </p>
    </div>

    <form class="flex flex-wrap items-end gap-4 rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] p-4" role="search" @submit.prevent>
      <label class="flex min-w-56 flex-1 flex-col gap-1.5">
        <span class="text-xs font-medium text-[var(--ui-text-toned)]">Search crate names</span>
        <input
          v-model="searchText"
          name="q"
          type="search"
          autocomplete="off"
          placeholder="Filter by crate name…"
          class="h-9 rounded-md border border-[var(--gallery-border-strong)] bg-[var(--gallery-wall)] px-3 text-sm text-[var(--ui-text-highlighted)] placeholder:text-[var(--ui-text-muted)] focus:border-[var(--ui-warning)] focus:outline-none"
        >
      </label>
      <label class="flex min-w-44 flex-col gap-1.5">
        <span class="text-xs font-medium text-[var(--ui-text-toned)]">Repository</span>
        <SelectWrap>
          <select
            v-model="repo"
            name="repo"
            class="gallery-select"
            @change="page = 1"
          >
            <option value="">All repositories</option>
            <option v-for="entry in repoOptions" :key="entry.name" :value="entry.name">
              {{ entry.name }}
            </option>
          </select>
        </SelectWrap>
      </label>
    </form>

    <p v-if="loading && items.length === 0" class="text-sm text-[var(--ui-text-muted)]">Loading…</p>
    <p v-else-if="failed && items.length === 0" class="text-sm text-[var(--ui-error)]">
      The crates could not be loaded.
    </p>
    <p v-else-if="!loading && items.length === 0" class="rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] px-4 py-4 text-sm text-[var(--ui-text-muted)]">
      No crates match.
    </p>

    <template v-else>
      <div class="flex flex-col gap-2.5 sm:hidden">
        <CrateTag
          v-for="crate in items"
          :key="`${crate.repo}/${crate.name}`"
          :crate="crate"
          :credit-line="findCrateCreditLine(crate.repo, repos)"
          :permanent="isLocalRepo(crate.repo)"
        />
      </div>

      <div class="relative hidden w-full min-w-0 overflow-x-auto rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] sm:block">
        <table class="w-full text-left text-sm">
          <caption class="sr-only">Crates, by repository and name</caption>
          <thead class="border-b border-[var(--gallery-border)] text-xs text-[var(--ui-text-muted)]">
            <tr>
              <th scope="col" class="px-4 py-2.5 font-medium">Name</th>
              <th scope="col" class="px-4 py-2.5 font-medium">Repository</th>
              <th scope="col" class="px-4 py-2.5 font-medium">Collection credit</th>
              <th scope="col" class="px-4 py-2.5 font-medium">Latest</th>
              <th scope="col" class="px-4 py-2.5 text-right font-medium">Versions</th>
            </tr>
          </thead>
          <tbody class="divide-y divide-[var(--gallery-border)]">
            <tr
              v-for="crate in items"
              :key="`${crate.repo}/${crate.name}`"
              class="hover:bg-[var(--gallery-elevated)]/40"
            >
              <td class="px-4 py-2.5">
                <NuxtLink
                  :to="crateHref(crate)"
                  class="font-semibold text-[var(--ui-text-highlighted)] hover:underline"
                >
                  {{ crate.name }}
                </NuxtLink>
              </td>
              <td class="px-4 py-2.5 text-[var(--ui-text-toned)]">{{ crate.repo }}</td>
              <td
                class="px-4 py-2.5 text-xs"
                :class="isLocalRepo(crate.repo) ? 'font-medium text-[var(--ui-success)]' : 'text-[var(--ui-text-muted)]'"
              >
                {{ findCrateCreditLine(crate.repo, repos) }}
              </td>
              <td class="px-4 py-2.5 font-mono text-xs text-[var(--ui-text)]">{{ crate.latest ?? '—' }}</td>
              <td class="px-4 py-2.5 text-right text-[var(--ui-text)] tabular-nums">{{ crate.versions.toLocaleString() }}</td>
            </tr>
          </tbody>
        </table>
      </div>
    </template>

    <nav aria-label="Pages" class="flex flex-wrap items-center justify-between gap-4 text-sm">
      <UButton
        label="Previous"
        variant="outline"
        color="neutral"
        :disabled="page <= 1"
        @click="page -= 1"
      />
      <span class="text-[var(--ui-text-muted)] tabular-nums">Page {{ page }} of {{ pageCount }}</span>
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
