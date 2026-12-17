<script setup lang="ts">
import type { CollectionState } from '~/components/CollectionLabel.vue'
import { ApiError } from '~/composables/useApi'
import type { AuditEntry, CrateSummary, PageAuditEntry, PageCrateSummary, Repo, Stats, UpstreamHealth } from '~/types'

const api = useApi()
const toastError = useToastError()
const { isOwner, load: loadMe } = useMe()

const stats = ref<Stats | null>(null)
const repos = ref<Repo[]>([])
const crates = ref<CrateSummary[]>([])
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
    const [nextStats, nextRepos, nextCrates, page] = await Promise.all([
      api.get<Stats>('/api/v1/admin/stats'),
      api.get<Repo[]>('/api/v1/admin/repos').catch(() => [] as Repo[]),
      api.get<PageCrateSummary>('/api/v1/admin/crates?per_page=12').catch(() => null),
      loadAuditIfOwner(),
    ])
    stats.value = nextStats
    repos.value = nextRepos
    crates.value = nextCrates?.items ?? []
    audit.value = page?.items ?? []
  } catch (err) {
    failed.value = true
    toastError(err)
  } finally {
    loading.value = false
  }
}

onMounted(load)

const healthSentence = computed(() =>
  stats.value ? upstreamHealthSentence(stats.value.upstreams) : '',
)

const failingUpstreams = computed<UpstreamHealth[]>(() =>
  (stats.value?.upstreams ?? []).filter((entry) => !entry.ok),
)

const upstreamByRepo = computed(() => {
  const map = new Map<string, UpstreamHealth>()
  for (const entry of stats.value?.upstreams ?? []) {
    map.set(entry.repo, entry)
  }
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
  if (repo.kind === 'local') return 'Local collection'
  if (repo.kind === 'remote') {
    const host = upstreamHost(repo.remote?.upstream_index_url)
    return host ? `Remote cache · ${host}` : 'Remote cache'
  }
  const count = repo.members.length
  return `Virtual registry · ${count} ${count === 1 ? 'source' : 'sources'}`
}

function repoStateLabel(repo: Repo): string {
  if (repo.kind === 'local') return 'Stored by curator'
  if (repo.kind === 'remote') {
    const up = upstreamByRepo.value.get(repo.name)
    if (!up) return 'Not checked yet'
    if (!up.ok) {
      return up.last_error ? `Serving cache · ${up.last_error}` : 'Serving from cache'
    }
    return up.last_checked_at ? `Checked ${formatRelative(up.last_checked_at)}` : 'Not checked yet'
  }
  const target = repo.virtual?.default_publish_target
  return target ? `Publishes to ${target}` : 'Read-only resolution'
}

function isLocalRepo(repoName: string): boolean {
  return repos.value.find((entry) => entry.name === repoName)?.kind === 'local'
}
</script>

<template>
  <div class="flex w-full min-w-0 max-w-6xl flex-col gap-7">
    <div>
      <h1>Overview</h1>
      <p
        v-if="stats"
        class="mt-1 text-sm"
        :class="failingUpstreams.length > 0 ? 'text-[#d9a441]' : 'text-[#8c9aa9]'"
      >
        {{ healthSentence }}
      </p>
      <p
        v-if="stats"
        data-testid="inventory-summary"
        class="mt-2 text-xs text-[#8c9aa9] tabular-nums"
      >
        {{ stats.repos.toLocaleString() }} repositories · {{ stats.crates.toLocaleString() }} crates ·
        {{ stats.versions.toLocaleString() }} versions · {{ formatBytes(stats.blob_bytes) }} cached
        ({{ stats.cached_blobs.toLocaleString() }} blobs)
      </p>
    </div>

    <div v-if="loading && !stats" class="grid gap-4 md:grid-cols-2 xl:grid-cols-3" aria-busy="true">
      <div
        v-for="idx in 3"
        :key="idx"
        class="h-28 animate-pulse rounded-[2px] border border-[#253244] bg-[#121b27]"
      />
    </div>
    <p v-else-if="failed && !stats" class="text-sm text-[#f06b6b]">
      The overview could not be loaded.
    </p>

    <template v-if="stats">
      <!-- Collection labels -->
      <section aria-labelledby="collections-heading">
        <h2 id="collections-heading" class="sr-only">Collections</h2>
        <div
          v-if="repos.length > 0"
          data-testid="repo-labels"
          class="grid gap-4 md:grid-cols-2 xl:grid-cols-3"
        >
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
        <div
          v-else-if="stats.upstreams.length > 0"
          data-testid="repo-labels"
          class="grid gap-4 md:grid-cols-2 xl:grid-cols-3"
        >
          <CollectionLabel
            v-for="upstream in stats.upstreams"
            :key="upstream.repo"
            :title="upstream.repo"
            kind-line="Remote cache"
            :credit-line="`On loan from ${upstream.repo}`"
            :state="upstream.ok ? 'healthy' : 'degraded'"
            :state-label="
              !upstream.ok
                ? upstream.last_error
                  ? `Serving cache · ${upstream.last_error}`
                  : 'Serving from cache'
                : upstream.last_checked_at
                  ? `Checked ${formatRelative(upstream.last_checked_at)}`
                  : 'Not checked yet'
            "
            :to="`/repos/${encodeURIComponent(upstream.repo)}`"
          />
        </div>
        <p v-else class="text-sm text-[#8c9aa9]">No repositories configured.</p>
      </section>

      <!-- Upstream notice panel when degraded -->
      <div
        v-if="failingUpstreams.length > 0"
        role="status"
        class="flex items-start gap-3 rounded-[2px] border border-[#d9a441]/35 bg-[#1f2c3c] px-4 py-3 text-sm text-[#e8ecf0]"
      >
        <UIcon
          name="i-lucide-triangle-alert"
          class="mt-0.5 size-4 shrink-0 text-[#d9a441]"
          aria-hidden="true"
        />
        <div class="flex flex-col gap-1">
          <p v-for="upstream in failingUpstreams" :key="upstream.repo">
            <span class="font-semibold text-[#f1f4f7]">{{ upstream.repo }}</span>
            is reporting an upstream error<template v-if="upstream.last_error">: {{ upstream.last_error }}</template>.
            Cached crates remain available; uncached lookups fail closed.
            <span v-if="upstream.last_checked_at" class="text-xs text-[#9aa7b5]">
              (Last checked <RelativeTime :at="upstream.last_checked_at" />)
            </span>
          </p>
        </div>
      </div>

      <!-- Crates grid -->
      <section aria-labelledby="crates-heading" class="flex flex-col gap-3">
        <div class="flex items-baseline justify-between gap-4">
          <h2 id="crates-heading">Crates</h2>
          <NuxtLink
            to="/crates"
            class="text-xs font-medium text-[#c9d2dc] hover:text-[#f1f4f7] hover:underline"
          >
            Browse all crates
          </NuxtLink>
        </div>
        <div
          v-if="crates.length > 0"
          class="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4"
        >
          <CrateTag
            v-for="crate in crates"
            :key="`${crate.repo}/${crate.name}`"
            :crate="crate"
            :credit-line="findCrateCreditLine(crate.repo, repos)"
            :permanent="isLocalRepo(crate.repo)"
          />
        </div>
        <p v-else class="rounded-[2px] border border-[#253244] bg-[#121b27] px-4 py-4 text-sm text-[#8c9aa9]">
          No crates cached or published yet. Configure cargo on
          <NuxtLink to="/setup" class="text-[#c9d2dc] underline hover:text-[#f1f4f7]">Cargo setup</NuxtLink>
          to begin pulling or publishing crates.
        </p>
      </section>

      <!-- Admin audit preview -->
      <section v-if="isOwner" aria-labelledby="activity-heading" class="flex flex-col gap-3">
        <div class="flex items-baseline justify-between gap-4">
          <h2 id="activity-heading">Recent activity</h2>
          <NuxtLink
            to="/audit"
            class="text-xs font-medium text-[#c9d2dc] hover:text-[#f1f4f7] hover:underline"
          >
            Full audit log
          </NuxtLink>
        </div>
        <div class="relative w-full min-w-0 overflow-x-auto rounded-md border border-[#253244] bg-[#121b27]">
          <table v-if="audit.length > 0" class="w-full text-left text-sm">
            <caption class="sr-only">The ten most recent audit entries</caption>
            <thead class="border-b border-[#253244] text-xs text-[#8c9aa9]">
              <tr>
                <th scope="col" class="px-4 py-2.5 font-medium">When</th>
                <th scope="col" class="px-4 py-2.5 font-medium">Actor</th>
                <th scope="col" class="px-4 py-2.5 font-medium">Action</th>
                <th scope="col" class="px-4 py-2.5 font-medium">Target</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-[#253244]">
              <tr v-for="entry in audit" :key="entry.id" class="hover:bg-[#1f2c3c]/40">
                <td class="px-4 py-2 whitespace-nowrap text-[#9aa7b5]"><RelativeTime :at="entry.at" /></td>
                <td class="px-4 py-2 text-[#e8ecf0]">{{ entry.actor }}</td>
                <td class="px-4 py-2 font-mono text-xs text-[#c9d2dc]">{{ entry.action }}</td>
                <td class="px-4 py-2 text-[#c9d2dc]">{{ entry.target }}</td>
              </tr>
            </tbody>
          </table>
          <p v-else class="px-4 py-4 text-sm text-[#8c9aa9]">No activity yet.</p>
        </div>
      </section>
    </template>
  </div>
</template>
