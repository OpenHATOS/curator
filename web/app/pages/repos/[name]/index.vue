<script setup lang="ts">
import type { CreateRepo, Repo, Stats, UpdateRepo, UpstreamHealth } from '~/types'

const route = useRoute()
const api = useApi()
const toastError = useToastError()
const toast = useToast()
const { isOwner, load: loadMe } = useMe()

const name = computed(() => String(route.params.name))
const path = computed(() => `/api/v1/admin/repos/${encodeURIComponent(name.value)}`)
const browseHref = computed(() => `/crates?repo=${encodeURIComponent(name.value)}`)

const repo = ref<Repo | null>(null)
const upstream = ref<UpstreamHealth | null>(null)
const allRepos = ref<Repo[]>([])
const publishTarget = ref('')
const savingTarget = ref(false)
const saving = ref(false)
const confirmingDelete = ref(false)
const deleting = ref(false)
const loading = ref(true)
const failed = ref(false)

// Bumped on every load, so a reply for a repo the user has left is ignored.
let generation = 0

async function load() {
  const current = ++generation
  loading.value = true
  failed.value = false
  try {
    // The user is loaded with the repo, so the write controls appear in the same render.
    await loadMe()
    const fetched = await api.get<Repo>(`/api/v1/admin/repos/${encodeURIComponent(name.value)}`)
    const stats =
      fetched.kind === 'remote' ? await api.get<Stats>('/api/v1/admin/stats') : null
    // Virtual repos need every repo to tell local members from remote ones.
    const others =
      fetched.kind === 'virtual' ? await api.get<Repo[]>('/api/v1/admin/repos') : []
    if (current !== generation) return
    repo.value = fetched
    upstream.value = stats?.upstreams.find((entry) => entry.repo === fetched.name) ?? null
    allRepos.value = others
  } catch (err) {
    if (current !== generation) return
    failed.value = true
    toastError(err)
  } finally {
    if (current === generation) loading.value = false
  }
}

// The same page instance is reused when only the :name param changes.
watch(name, load, { immediate: true })

const localMembers = computed(() =>
  (repo.value?.members ?? []).filter(
    (member) => allRepos.value.find((other) => other.name === member)?.kind === 'local',
  ),
)

watch(
  () => repo.value?.virtual?.default_publish_target ?? '',
  (target) => {
    publishTarget.value = target
  },
  { immediate: true },
)

async function setPublishTarget(event: Event) {
  const value = (event.target as HTMLSelectElement).value
  savingTarget.value = true
  try {
    const body: UpdateRepo = { virtual: { default_publish_target: value || null } }
    repo.value = await api.patch<Repo>(path.value, body)
  } catch (err) {
    publishTarget.value = repo.value?.virtual?.default_publish_target ?? ''
    toastError(err)
  } finally {
    savingTarget.value = false
  }
}

function onSaved(saved: Repo) {
  repo.value = saved
}

async function save(payload: CreateRepo | UpdateRepo) {
  saving.value = true
  try {
    repo.value = await api.patch<Repo>(path.value, payload)
    toast.add({ title: 'Saved', color: 'success' })
  } catch (err) {
    toastError(err)
  } finally {
    saving.value = false
  }
}

async function remove() {
  deleting.value = true
  try {
    await api.del(path.value)
    await navigateTo('/repos')
  } catch (err) {
    toastError(err)
    confirmingDelete.value = false
  } finally {
    deleting.value = false
  }
}
</script>

<template>
  <p v-if="loading" class="text-muted">Loading…</p>
  <p v-else-if="failed || !repo" class="text-error">This repository could not be loaded.</p>
  <div v-else-if="repo" class="flex max-w-3xl flex-col gap-8">
    <div>
      <NuxtLink to="/repos" class="text-sm text-muted hover:underline">← Repositories</NuxtLink>
      <div class="mt-2 flex flex-wrap items-center gap-3">
        <h1 class="text-2xl font-semibold break-all">{{ repo.name }}</h1>
        <UBadge :label="repo.kind" variant="subtle" />
      </div>
      <p class="mt-1 text-sm text-muted">Created <RelativeTime :at="repo.created_at" /></p>
    </div>

    <template v-if="repo.kind === 'remote'">
      <UCard>
        <template #header>
          <h2 class="font-semibold">Upstream</h2>
        </template>
        <div v-if="upstream" class="flex flex-col gap-1">
          <p class="flex items-center gap-2">
            <span
              class="size-2.5 shrink-0 rounded-full"
              :class="upstream.ok ? 'bg-success' : 'bg-error'"
              aria-hidden="true"
            />
            {{ upstream.ok ? 'Healthy' : 'Failing' }}
          </p>
          <p v-if="upstream.last_error" class="text-sm text-error">{{ upstream.last_error }}</p>
          <p class="text-sm text-muted">
            <template v-if="upstream.last_checked_at">
              Last checked <RelativeTime :at="upstream.last_checked_at" />
            </template>
            <template v-else>Not checked yet</template>
          </p>
        </div>
        <p v-else class="text-sm text-muted">Not checked yet.</p>
      </UCard>

      <UCard v-if="isOwner">
        <template #header>
          <h2 class="font-semibold">Settings</h2>
        </template>
        <RepoForm mode="edit" :initial="repo" :pending="saving" @submit="save" />
      </UCard>
    </template>

    <p v-else-if="repo.kind === 'local'" class="text-sm text-muted">
      Local repository. Crates published here are stored by curator.
    </p>

    <section v-else aria-labelledby="members-heading" class="flex flex-col gap-8">
      <div class="flex flex-col gap-3">
        <h2 id="members-heading" class="font-semibold">Members, in order</h2>
        <p class="text-sm text-muted">
          A crate name is served by the first member, in this order, that owns it. If a member is
          unavailable, resolution stops there.
        </p>
        <MemberOrder :repo="repo" :all-repos="allRepos" @saved="onSaved" />
      </div>

      <div class="flex flex-col gap-3">
        <h2 class="font-semibold">Publish target</h2>
        <label v-if="isOwner" class="flex max-w-xs flex-col gap-1.5">
          <span class="text-sm text-muted">Where crates published to this repo are stored</span>
          <select
            v-model="publishTarget"
            name="default_publish_target"
            class="rounded-md border border-default bg-default px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-primary disabled:opacity-60"
            :disabled="savingTarget"
            @change="setPublishTarget"
          >
            <option value="">None</option>
            <option v-for="member in localMembers" :key="member" :value="member">{{ member }}</option>
          </select>
        </label>
        <p v-else class="text-sm">
          <span class="text-muted">Where crates published to this repo are stored:</span>
          {{ repo.virtual?.default_publish_target || 'None' }}
        </p>
      </div>

      <ResolveExplainer :virtual-repo="repo.name" />
    </section>

    <div v-if="repo.kind !== 'virtual'">
      <UButton :to="browseHref" label="Browse crates" variant="outline" color="neutral" />
    </div>

    <section
      v-if="isOwner"
      aria-labelledby="danger-heading"
      class="flex flex-col gap-3 border-t border-default pt-6"
    >
      <h2 id="danger-heading" class="font-semibold text-error">Danger zone</h2>
      <p class="text-sm text-muted">
        Deleting a repository removes its crate records. Blobs stay on disk.
      </p>
      <div>
        <UButton
          label="Delete repository"
          color="error"
          variant="outline"
          @click="confirmingDelete = true"
        />
      </div>
    </section>

    <ConfirmTyped
      v-model:open="confirmingDelete"
      title="Delete repository?"
      :message="`Delete ${repo.name}? This cannot be undone.`"
      :expected="repo.name"
      confirm-label="Delete repository"
      :loading="deleting"
      @confirm="remove"
    />
  </div>
</template>
