<script setup lang="ts">
import type { AuditEntry, PageAuditEntry, Repo, Stats, UpstreamHealth } from '~/types'

const api = useApi()
const toastError = useToastError()
const { isOwner, load: loadMe } = useMe()

const repos = ref<Repo[]>([])
const upstreams = ref<UpstreamHealth[]>([])
const localCrateCounts = ref(new Map<string, number>())
const audit = ref<AuditEntry[]>([])
const loading = ref(true)
const failed = ref(false)

async function load() {
  loading.value = true
  failed.value = false
  try {
    await loadMe()
    const reposPromise = api.get<Repo[]>('/api/v1/admin/repos')
    const countsPromise = reposPromise
      .then((list) => fetchLocalCrateCounts(api.get, list))
      .catch(() => new Map<string, number>())
    const auditPromise = isOwner.value
      ? api.get<PageAuditEntry>('/api/v1/admin/audit?action=crate.publish&per_page=20').catch(() => null)
      : Promise.resolve(null)
    const [fetchedRepos, stats, nextCounts, auditPage] = await Promise.all([
      reposPromise,
      api.get<Stats>('/api/v1/admin/stats').catch(() => null),
      countsPromise,
      auditPromise,
    ])
    repos.value = fetchedRepos
    upstreams.value = stats?.upstreams ?? []
    localCrateCounts.value = nextCounts
    audit.value = auditPage?.items ?? []
  } catch (err) {
    failed.value = true
    toastError(err)
  } finally {
    loading.value = false
  }
}

onMounted(load)

const upstreamByRepo = computed(() => {
  const map = new Map<string, UpstreamHealth>()
  for (const entry of upstreams.value) map.set(entry.repo, entry)
  return map
})

const orderedRepos = computed(() => sortReposByPrecedence(repos.value))
const publishByRepo = computed(() =>
  isOwner.value ? latestPublishByRepo(audit.value) : new Map<string, string>(),
)

function stateLineFor(repo: Repo): string {
  return repoLabelStateLine(repo, {
    upstreamByRepo: upstreamByRepo.value,
    localCrateCounts: localCrateCounts.value,
    lastPublishByRepo: publishByRepo.value,
  })
}
</script>

<template>
  <div class="flex max-w-6xl flex-col gap-6">
    <div class="flex flex-wrap items-center justify-between gap-4">
      <div>
        <h1>Repositories</h1>
        <p class="mt-1 text-sm text-[var(--ui-text-muted)]">
          Local collections, pull-through caches, and virtual registries that resolve crate names.
        </p>
      </div>
      <UButton v-if="isOwner" to="/repos/new" label="New repository" icon="i-lucide-plus" />
    </div>

    <p v-if="loading && repos.length === 0" class="text-sm text-[var(--ui-text-muted)]">Loading…</p>
    <p v-else-if="failed && repos.length === 0" class="text-sm text-[var(--ui-error)]">
      The repositories could not be loaded.
    </p>
    <p v-else-if="!loading && repos.length === 0" class="rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] px-4 py-4 text-sm text-[var(--ui-text-muted)]">
      No repositories yet.
    </p>

    <div v-else class="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
      <CollectionLabel
        v-for="repo in orderedRepos"
        :key="repo.name"
        :title="repo.name"
        :kind-line="repoLabelKindLine(repo)"
        :credit-line="repoCreditLine(repo)"
        :state="repoLabelState(repo, upstreamByRepo)"
        :state-label="stateLineFor(repo)"
        :permanent="repo.kind === 'local'"
        :to="`/repos/${encodeURIComponent(repo.name)}`"
      />
    </div>
  </div>
</template>
