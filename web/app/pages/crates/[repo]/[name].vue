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
  color: 'error' | 'warning' | 'info'
}

/** The yanked badge for a version, or null when the version is not yanked. */
function yankBadge(version: CrateVersion): Badge | null {
  if (version.yank_override !== undefined && version.yank_override !== null) {
    return version.yanked
      ? { label: 'yanked (override)', color: 'error' }
      : { label: 'available (override)', color: 'info' }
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
  <p v-if="loading && !detail" class="text-muted">Loading…</p>
  <p v-else-if="failed || !repo || !detail" class="text-error">This crate could not be loaded.</p>
  <div v-else class="flex max-w-5xl flex-col gap-8">
    <div>
      <NuxtLink :to="browseHref" class="text-sm text-muted hover:underline">← Crates</NuxtLink>
      <h1 ref="heading" tabindex="-1" class="mt-2 text-2xl font-semibold break-all focus:outline-none">{{ crateName }}</h1>
      <p class="mt-1 text-sm text-muted">
        In
        <NuxtLink
          :to="`/repos/${encodeURIComponent(repoName)}`"
          class="hover:underline"
        >{{ repoName }}</NuxtLink>
        <template v-if="detail.repo !== repoName">, served by {{ detail.repo }}</template>
      </p>
    </div>

    <p
      v-if="isTombstone"
      role="status"
      class="rounded-md border border-default bg-elevated p-4 text-sm"
    >
      This name is reserved by {{ detail.repo }} with no versions. Release the name to let
      lower-precedence repositories serve it.
    </p>

    <div v-if="detail.versions.length > 0" class="overflow-x-auto">
      <table ref="versionsTable" tabindex="-1" class="w-full text-left text-sm focus:outline-none">
        <caption class="sr-only">Versions of {{ crateName }}</caption>
        <thead class="text-muted">
          <tr>
            <th scope="col" class="py-2 pr-4 font-medium">Version</th>
            <th scope="col" class="py-2 pr-4 font-medium">Yanked</th>
            <th scope="col" class="py-2 pr-4 font-medium">Cached</th>
            <th scope="col" class="py-2 pr-4 font-medium">Checksum</th>
            <th scope="col" class="py-2 pr-4 font-medium">Fetched / published</th>
            <th v-if="canEdit" scope="col" class="py-2 font-medium">
              <span class="sr-only">Actions</span>
            </th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="version in detail.versions" :key="version.version" class="border-t border-default">
            <td class="py-3 pr-4 font-mono">{{ version.version }}</td>
            <td class="py-3 pr-4">
              <UBadge
                v-if="yankBadge(version)"
                :label="yankBadge(version)!.label"
                :color="yankBadge(version)!.color"
                variant="subtle"
              />
            </td>
            <td class="py-3 pr-4">{{ version.cached ? 'yes' : 'no' }}</td>
            <td class="py-3 pr-4">
              <div class="flex items-center gap-2">
                <code class="font-mono" :title="version.cksum">{{ shortChecksum(version.cksum) }}</code>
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
            <td class="py-3 pr-4 whitespace-nowrap">
              <div v-if="version.published_at">Published <RelativeTime :at="version.published_at" /></div>
              <div v-if="version.fetched_at">Fetched <RelativeTime :at="version.fetched_at" /></div>
              <div v-if="!version.published_at && !version.fetched_at" class="text-muted">—</div>
            </td>
            <td v-if="canEdit" class="py-3 text-right">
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
      class="flex flex-col gap-3 border-t border-default pt-6"
    >
      <h2 id="danger-heading" class="font-semibold text-error">Crate name</h2>
      <p v-if="isTombstone" class="text-sm text-muted">
        The name is free of versions. Releasing it lets lower-precedence repositories serve it.
      </p>
      <p v-else class="text-sm text-muted">Delete every version to release this name.</p>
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
