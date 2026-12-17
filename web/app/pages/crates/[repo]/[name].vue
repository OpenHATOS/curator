<script setup lang="ts">
import type { CrateDetail, CrateVersion, Repo } from '~/types'

const route = useRoute()
const api = useApi()
const toastError = useToastError()
const toast = useToast()
const { isOwner, load: loadMe } = useMe()

const repoName = computed(() => String(route.params.repo))
const crateName = computed(() => String(route.params.name))
const repoPath = computed(() => `/api/v1/admin/repos/${encodeURIComponent(repoName.value)}`)
const cratePath = computed(() => `${repoPath.value}/crates/${encodeURIComponent(crateName.value)}`)
const browseHref = computed(() => `/crates?repo=${encodeURIComponent(repoName.value)}`)

function versionPath(version: string): string {
  return `${cratePath.value}/versions/${encodeURIComponent(version)}`
}

const repo = ref<Repo | null>(null)
const detail = ref<CrateDetail | null>(null)
const loading = ref(true)
const failed = ref(false)
const heading = ref<HTMLElement | null>(null)
const versionsTable = ref<HTMLElement | null>(null)

// Bumped on every load, so a reply for a crate the user has left is ignored.
let generation = 0

async function load() {
  const current = ++generation
  loading.value = true
  failed.value = false
  try {
    // The user is loaded with the crate, so the write controls appear in the same render.
    const [, fetchedRepo, fetchedDetail] = await Promise.all([
      loadMe(),
      api.get<Repo>(repoPath.value),
      api.get<CrateDetail>(cratePath.value),
    ])
    if (current !== generation) return
    repo.value = fetchedRepo
    detail.value = fetchedDetail
  } catch (err) {
    if (current !== generation) return
    failed.value = true
    toastError(err)
  } finally {
    if (current === generation) loading.value = false
  }
}

watch([repoName, crateName], load, { immediate: true })

// Members read crates but do not change them. Only owners see the override, delete and release controls.
const canEdit = computed(
  () => isOwner.value && (repo.value?.kind === 'remote' || repo.value?.kind === 'local'),
)

// Releasing a name is offered only once every version is gone, so it is a tombstone.
const isTombstone = computed(
  () => detail.value?.tombstone === true && detail.value.versions.length === 0,
)

interface Badge {
  label: string
  color: 'error' | 'warning' | 'success'
}

/** The yanked badge for a version, or null when the version is not yanked and not overridden. */
function yankBadge(version: CrateVersion): Badge | null {
  if (version.yank_override !== undefined && version.yank_override !== null) {
    return version.yanked
      ? { label: 'yanked (override)', color: 'error' }
      : { label: 'available (override)', color: 'success' }
  }
  if (version.yanked && version.upstream_yanked) return { label: 'upstream yanked', color: 'warning' }
  if (version.yanked) return { label: 'yanked', color: 'error' }
  return null
}

function shortChecksum(cksum: string): string {
  return `${cksum.slice(0, 12)}…`
}

async function copyChecksum(cksum: string) {
  try {
    await navigator.clipboard.writeText(cksum)
    toast.add({ title: 'Checksum copied', color: 'success' })
  } catch {
    toast.add({ title: 'Could not copy the checksum', color: 'error' })
  }
}

async function setOverride(version: CrateVersion, yanked: boolean | null) {
  try {
    await api.put(`${versionPath(version.version)}/yank-override`, { yanked })
    await load()
    // The table stays mounted during the reload, so focus returns to the row's button.
    await nextTick()
    document.getElementById(`override-${version.version}`)?.focus()
  } catch (err) {
    toastError(err)
  }
}

function overrideItems(version: CrateVersion) {
  return [
    { label: 'Force yanked', onSelect: () => setOverride(version, true) },
    { label: 'Force available', onSelect: () => setOverride(version, false) },
    { label: 'Follow upstream', onSelect: () => setOverride(version, null) },
  ]
}

/** Whether the policy says something about the version. An allowed version or a local repo shows nothing. */
function hasPolicyBadge(version: CrateVersion): boolean {
  return version.policy === 'blocked' || version.policy === 'dry_run' || version.policy === 'waived'
}

// The server's spelling of the crate name, which can differ in case from the URL.
const displayName = computed(() => detail.value?.name ?? crateName.value)

const deleteOpen = ref(false)
const deleteTarget = ref('')
const deleting = ref(false)

const deleteMessage = computed(() => {
  const base = `Version ${deleteTarget.value} of ${displayName.value} will be removed from ${repoName.value}. Its blob stays on disk.`
  if (detail.value?.versions.length !== 1) return base
  return `${base} This is the last version. The name stays reserved by ${detail.value.repo} until you release it.`
})

function askDelete(version: string) {
  deleteTarget.value = version
  deleteOpen.value = true
}

async function deleteVersion() {
  deleting.value = true
  try {
    await api.del(versionPath(deleteTarget.value))
    deleteOpen.value = false
    await load()
    // The deleted row is gone, so focus moves to the table, or to the heading when no versions are left.
    await nextTick()
    ;(versionsTable.value ?? heading.value)?.focus()
  } catch (err) {
    toastError(err)
  } finally {
    deleting.value = false
  }
}

const releaseOpen = ref(false)
const releasing = ref(false)

async function releaseName() {
  releasing.value = true
  try {
    await api.del(cratePath.value)
    await navigateTo(browseHref.value)
  } catch (err) {
    toastError(err)
    releaseOpen.value = false
  } finally {
    releasing.value = false
  }
}
</script>

<template>
  <p v-if="loading && !detail" class="text-sm text-[var(--ui-text-muted)]">Loading…</p>
  <p v-else-if="failed || !repo || !detail" class="text-sm text-[var(--ui-error)]">
    This crate could not be loaded.
  </p>
  <div v-else class="flex max-w-5xl flex-col gap-7">
    <div class="flex flex-col gap-4">
      <div>
        <NuxtLink :to="browseHref" class="inline-flex items-center gap-1.5 text-sm text-[var(--ui-text-muted)] hover:text-[var(--ui-text-highlighted)] hover:underline">
          <UIcon name="i-lucide-arrow-left" class="size-3.5" aria-hidden="true" />
          <span>Crates</span>
        </NuxtLink>
        <h1 ref="heading" tabindex="-1" class="mt-2 break-all focus:outline-none">
          {{ displayName }}
        </h1>
      </div>

      <div class="max-w-md">
        <CollectionLabel
          :title="repo.name"
          :kind-line="`${repoKindLabel(repo.kind)} · ${detail.versions.length} ${detail.versions.length === 1 ? 'version' : 'versions'}`"
          :credit-line="repoCreditLine(repo)"
          :permanent="repo.kind === 'local'"
          :to="`/repos/${encodeURIComponent(repo.name)}`"
          compact
        />
      </div>
    </div>

    <div
      v-if="isTombstone"
      role="status"
      class="flex items-start gap-3 rounded-[2px] border border-[var(--gallery-border-strong)] bg-[var(--gallery-elevated)] px-4 py-3 text-sm text-[var(--label-bg)]"
    >
      <UIcon name="i-lucide-info" class="mt-0.5 size-4 shrink-0 text-[var(--ui-text-toned)]" aria-hidden="true" />
      <p>
        This name is reserved by {{ detail.repo }} with no versions. Release the name to let
        lower-precedence repositories serve it.
      </p>
    </div>

    <div v-if="detail.versions.length > 0" class="relative w-full min-w-0 overflow-x-auto rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)]">
      <table ref="versionsTable" tabindex="-1" class="w-full text-left text-sm focus:outline-none">
        <caption class="sr-only">Versions of {{ crateName }}</caption>
        <thead class="hidden border-b border-[var(--gallery-border)] text-xs text-[var(--ui-text-muted)] sm:table-header-group">
          <tr>
            <th scope="col" class="px-4 py-2.5 font-medium">Version</th>
            <th scope="col" class="px-4 py-2.5 font-medium">State</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Cached</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Checksum</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Fetched / published</th>
            <th v-if="canEdit" scope="col" class="px-4 py-2.5 text-right font-medium">
              <span class="sr-only">Actions</span>
            </th>
          </tr>
        </thead>
        <tbody class="divide-y divide-[var(--gallery-border)]">
          <tr
            v-for="version in detail.versions"
            :key="version.version"
            class="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-2 px-4 py-3 hover:bg-[var(--gallery-elevated)]/40 sm:table-row sm:p-0"
          >
            <td class="block font-mono text-xs font-medium text-[var(--ui-text-highlighted)] sm:table-cell sm:px-4 sm:py-2.5">{{ version.version }}</td>
            <td class="block justify-self-end sm:table-cell sm:px-4 sm:py-2.5">
              <div class="flex flex-wrap items-center justify-end gap-1.5">
                <UBadge
                  v-if="yankBadge(version)"
                  :label="yankBadge(version)!.label"
                  :color="yankBadge(version)!.color"
                  variant="subtle"
                />
                <PolicyBadge
                  v-if="hasPolicyBadge(version)"
                  :policy="version.policy"
                  :blocked-reasons="version.blocked_reasons ?? []"
                  :dry-run-reasons="version.dry_run_reasons ?? []"
                  :waived-reasons="version.waived_reasons ?? []"
                />
                <span v-if="!yankBadge(version) && !hasPolicyBadge(version)" class="text-xs text-[var(--ui-text-dimmed)]">—</span>
              </div>
            </td>
            <td class="hidden text-[var(--ui-text)] sm:table-cell sm:px-4 sm:py-2.5">{{ version.cached ? 'yes' : 'no' }}</td>
            <td class="block min-w-0 sm:table-cell sm:px-4 sm:py-2.5">
              <div class="flex items-center gap-2">
                <code class="font-mono text-xs text-[var(--ui-text)]" :title="version.cksum">{{ shortChecksum(version.cksum) }}</code>
                <UButton
                  icon="i-lucide-copy"
                  size="xs"
                  variant="ghost"
                  color="neutral"
                  :aria-label="`Copy checksum for ${version.version}`"
                  @click="copyChecksum(version.cksum)"
                />
              </div>
            </td>
            <td class="hidden whitespace-nowrap text-xs text-[var(--ui-text-toned)] sm:table-cell sm:px-4 sm:py-2.5">
              <div v-if="version.published_at">Published <RelativeTime :at="version.published_at" /></div>
              <div v-if="version.fetched_at">Fetched <RelativeTime :at="version.fetched_at" /></div>
              <div v-if="!version.published_at && !version.fetched_at" class="text-[var(--ui-text-dimmed)]">—</div>
            </td>
            <td v-if="canEdit" class="block justify-self-end sm:table-cell sm:px-4 sm:py-2.5 sm:text-right">
              <UDropdownMenu v-if="repo.kind === 'remote'" :items="overrideItems(version)">
                <UButton
                  :id="`override-${version.version}`"
                  label="Override"
                  trailing-icon="i-lucide-chevron-down"
                  size="sm"
                  variant="outline"
                  color="neutral"
                  :aria-label="`Override yank state of ${version.version}`"
                />
              </UDropdownMenu>
              <UButton
                v-else
                label="Delete version"
                size="sm"
                color="error"
                variant="outline"
                :aria-label="`Delete version ${version.version}`"
                @click="askDelete(version.version)"
              />
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <section
      v-if="repo.kind === 'local' && isOwner"
      aria-labelledby="danger-heading"
      class="flex flex-col gap-3 border-t border-[var(--gallery-border)] pt-6"
    >
      <h2 id="danger-heading">Release this name</h2>
      <p v-if="isTombstone" class="text-sm text-[var(--ui-text-muted)]">
        The name is free of versions. Releasing it lets lower-precedence repositories serve it.
      </p>
      <p v-else class="text-sm text-[var(--ui-text-muted)]">Delete every version to release this name.</p>
      <div v-if="isTombstone">
        <UButton label="Release name" color="error" variant="outline" @click="releaseOpen = true" />
      </div>
    </section>

    <ConfirmTyped
      v-model:open="deleteOpen"
      title="Delete version?"
      :message="deleteMessage"
      :expected="deleteTarget"
      confirm-label="Delete version"
      :loading="deleting"
      @confirm="deleteVersion"
    />

    <ConfirmTyped
      v-model:open="releaseOpen"
      title="Release name?"
      :message="`Release ${displayName} from ${repoName}. Lower-precedence repositories can then serve this name.`"
      :expected="displayName"
      confirm-label="Release name"
      :loading="releasing"
      @confirm="releaseName"
    />
  </div>
</template>
