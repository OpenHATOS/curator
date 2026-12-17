<script setup lang="ts">
import { ApiError } from '~/composables/useApi'
import type { AuditEntry, CrateSummary, PageAuditEntry, PageCrateSummary, Repo, Stats, UpstreamHealth } from '~/types'

const api = useApi()
const toastError = useToastError()
const { isOwner, load: loadMe } = useMe()

const stats = ref<Stats | null>(null)
const repos = ref<Repo[]>([])
const localCrateCounts = ref(new Map<string, number>())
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
    const reposPromise = api.get<Repo[]>('/api/v1/admin/repos').catch(() => [] as Repo[])
    const countsPromise = reposPromise.then((list) => fetchLocalCrateCounts(api.get, list))
    const [nextStats, nextRepos, nextCrates, page, nextCounts] = await Promise.all([
      api.get<Stats>('/api/v1/admin/stats'),
      reposPromise,
      api.get<PageCrateSummary>('/api/v1/admin/crates?per_page=12').catch(() => null),
      loadAuditIfOwner(),
      countsPromise,
    ])
    stats.value = nextStats
    repos.value = nextRepos
    localCrateCounts.value = nextCounts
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
        :class="failingUpstreams.length > 0 ? 'text-[var(--ui-warning)]' : 'text-[var(--ui-text-muted)]'"
      >
        {{ healthSentence }}
      </p>
      <p
        v-if="stats"
        data-testid="inventory-summary"
        class="mt-2 text-xs text-[var(--ui-text-muted)] tabular-nums"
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
        class="h-28 animate-pulse rounded-[2px] border border-[var(--gallery-border)] bg-[var(--gallery-panel)]"
      />
    </div>
    <p v-else-if="failed && !stats" class="text-sm text-[var(--ui-error)]">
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
        <p v-else class="text-sm text-[var(--ui-text-muted)]">No repositories configured.</p>
      </section>

      <!-- Upstream notice panel when degraded -->
      <StatusNotice v-if="failingUpstreams.length > 0">
        <div class="flex flex-col gap-1">
          <p v-for="upstream in failingUpstreams" :key="upstream.repo">
            <span class="font-semibold text-[var(--ui-text-highlighted)]">{{ upstream.repo }}</span>
            is reporting an upstream error<template v-if="upstream.last_error">: {{ upstream.last_error }}</template>.
            Cached crates remain available; uncached lookups fail closed.
            <span v-if="upstream.last_checked_at" class="text-xs text-[var(--ui-text-toned)]">
              (Last checked <RelativeTime :at="upstream.last_checked_at" />)
            </span>
          </p>
        </div>
      </StatusNotice>

      <!-- Crates grid -->
      <section aria-labelledby="crates-heading" class="flex flex-col gap-3">
        <div class="flex items-baseline justify-between gap-4">
          <h2 id="crates-heading">Crates</h2>
          <NuxtLink
            to="/crates"
            class="text-xs font-medium text-[var(--ui-text)] hover:text-[var(--ui-text-highlighted)] hover:underline"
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
        <p v-else class="rounded-[2px] border border-[var(--gallery-border)] bg-[var(--gallery-panel)] px-4 py-4 text-sm text-[var(--ui-text-muted)]">
          No crates cached or published yet. Configure cargo on
          <NuxtLink to="/setup" class="text-[var(--ui-text)] underline hover:text-[var(--ui-text-highlighted)]">Cargo setup</NuxtLink>
          to begin pulling or publishing crates.
        </p>
      </section>

      <!-- Admin audit preview -->
      <section v-if="isOwner" aria-labelledby="activity-heading" class="flex flex-col gap-3">
        <div class="flex items-baseline justify-between gap-4">
          <h2 id="activity-heading">Recent activity</h2>
          <NuxtLink
            to="/audit"
            class="text-xs font-medium text-[var(--ui-text)] hover:text-[var(--ui-text-highlighted)] hover:underline"
          >
            Full audit log
          </NuxtLink>
        </div>
        <div class="relative w-full min-w-0 overflow-x-auto rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)]">
          <table v-if="audit.length > 0" class="w-full text-left text-sm">
            <caption class="sr-only">The ten most recent audit entries</caption>
            <thead class="border-b border-[var(--gallery-border)] text-xs text-[var(--ui-text-muted)]">
              <tr>
                <th scope="col" class="px-4 py-2.5 font-medium">When</th>
                <th scope="col" class="px-4 py-2.5 font-medium">Actor</th>
                <th scope="col" class="px-4 py-2.5 font-medium">Action</th>
                <th scope="col" class="px-4 py-2.5 font-medium">Target</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-[var(--gallery-border)]">
              <tr v-for="entry in audit" :key="entry.id" class="hover:bg-[var(--gallery-elevated)]/40">
                <td class="px-4 py-2 whitespace-nowrap text-[var(--ui-text-toned)]"><RelativeTime :at="entry.at" /></td>
                <td class="px-4 py-2 text-[var(--color-gallery-100)]">{{ entry.actor }}</td>
                <td class="px-4 py-2 font-mono text-xs text-[var(--ui-text)]">{{ entry.action }}</td>
                <td class="px-4 py-2 text-[var(--ui-text)]">{{ entry.target }}</td>
              </tr>
            </tbody>
          </table>
          <p v-else class="px-4 py-4 text-sm text-[var(--ui-text-muted)]">No activity yet.</p>
        </div>
      </section>
    </template>
  </div>
</template>
