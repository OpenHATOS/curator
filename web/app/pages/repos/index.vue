<script setup lang="ts">
import type { CollectionState } from '~/components/CollectionLabel.vue'
import type { Repo, Stats, UpstreamHealth } from '~/types'

const api = useApi()
const toastError = useToastError()
const { isOwner, load: loadMe } = useMe()

const repos = ref<Repo[]>([])
const upstreams = ref<UpstreamHealth[]>([])
const loading = ref(true)
const failed = ref(false)

async function load() {
  loading.value = true
  failed.value = false
  try {
    const [, fetchedRepos, stats] = await Promise.all([
      loadMe(),
      api.get<Repo[]>('/api/v1/admin/repos'),
      api.get<Stats>('/api/v1/admin/stats').catch(() => null),
    ])
    repos.value = fetchedRepos
    upstreams.value = stats?.upstreams ?? []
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

function repoState(repo: Repo): CollectionState {
  if (repo.kind === 'remote') {
    const up = upstreamByRepo.value.get(repo.name)
    return up && !up.ok ? 'degraded' : 'healthy'
  }
  if (repo.kind === 'virtual') {
    const degradedMember = repo.members.some((member) => {
      const up = upstreamByRepo.value.get(member)
      return up !== undefined && !up.ok
    })
    return degradedMember ? 'degraded' : 'healthy'
  }
  return 'healthy'
}

function repoKindLine(repo: Repo): string {
  if (repo.kind === 'remote') {
    const host = upstreamHost(repo.remote?.upstream_index_url)
    return host ? `Remote cache · ${host}` : 'Remote cache'
  }
  if (repo.kind === 'virtual') {
    const count = repo.members.length
    return `Virtual registry · ${count} ${count === 1 ? 'source' : 'sources'}`
  }
  return 'Local collection'
}

function repoStateLabel(repo: Repo): string {
  if (repo.kind === 'remote') {
    const up = upstreamByRepo.value.get(repo.name)
    if (up && !up.ok) {
      return up.last_error ? `Serving cache · ${up.last_error}` : 'Serving from cache'
    }
    if (up?.last_checked_at) return `Checked ${formatRelative(up.last_checked_at)}`
  }
  return `Created ${formatRelative(repo.created_at)}`
}
</script>

<template>
  <div class="flex max-w-6xl flex-col gap-6">
    <div class="flex flex-wrap items-center justify-between gap-4">
      <div>
        <h1>Repositories</h1>
        <p class="mt-1 text-sm text-[#8c9aa9]">
          Local collections, pull-through caches, and virtual registries that resolve crate names.
        </p>
      </div>
      <UButton v-if="isOwner" to="/repos/new" label="New repository" icon="i-lucide-plus" />
    </div>

    <p v-if="loading && repos.length === 0" class="text-sm text-[#8c9aa9]">Loading…</p>
    <p v-else-if="failed && repos.length === 0" class="text-sm text-[#f06b6b]">
      The repositories could not be loaded.
    </p>
    <p v-else-if="!loading && repos.length === 0" class="rounded-md border border-[#253244] bg-[#121b27] px-4 py-4 text-sm text-[#8c9aa9]">
      No repositories yet.
    </p>

    <div v-else class="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
      <CollectionLabel
        v-for="repo in repos"
        :key="repo.name"
        :title="repo.name"
        :kind-line="repoKindLine(repo)"
        :credit-line="repoCreditLine(repo)"
        :state="repoState(repo)"
        :state-label="repoStateLabel(repo)"
        :permanent="repo.kind === 'local'"
        :to="`/repos/${encodeURIComponent(repo.name)}`"
      />
    </div>
  </div>
</template>
