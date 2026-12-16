<script setup lang="ts">
import type { CreateRepo, Repo, Stats, UpdateRepo, UpstreamHealth } from '~/types'

const route = useRoute()
const api = useApi()
const toastError = useToastError()
const toast = useToast()

const name = computed(() => String(route.params.name))
const path = computed(() => `/api/v1/admin/repos/${encodeURIComponent(name.value)}`)
const browseHref = computed(() => `/crates?repo=${encodeURIComponent(name.value)}`)

const repo = ref<Repo | null>(null)
const upstream = ref<UpstreamHealth | null>(null)
const saving = ref(false)
const confirmingDelete = ref(false)
const deleting = ref(false)
const loading = ref(true)
const failed = ref(false)

async function load() {
  try {
    repo.value = await api.get<Repo>(path.value)
    if (repo.value.kind === 'remote') {
      const stats = await api.get<Stats>('/api/v1/admin/stats')
      upstream.value = stats.upstreams.find((entry) => entry.repo === name.value) ?? null
    }
  } catch (err) {
    failed.value = true
    toastError(err)
  } finally {
    loading.value = false
  }
}

onMounted(load)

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

      <UCard>
        <template #header>
          <h2 class="font-semibold">Settings</h2>
        </template>
        <RepoForm mode="edit" :initial="repo" :pending="saving" @submit="save" />
      </UCard>
    </template>

    <p v-else-if="repo.kind === 'local'" class="text-sm text-muted">
      Local repository. Crates published here are stored by curator.
    </p>

    <section v-else aria-labelledby="members-heading" class="flex flex-col gap-3">
      <h2 id="members-heading" class="font-semibold">Members, in order</h2>
      <!-- Task 3: MemberOrder + ResolveExplainer -->
      <ol v-if="repo.members.length > 0" class="list-decimal space-y-1 pl-6">
        <li v-for="member in repo.members" :key="member">
          <NuxtLink
            :to="`/repos/${encodeURIComponent(member)}`"
            class="hover:underline focus-visible:ring-2 focus-visible:ring-primary"
          >
            {{ member }}
          </NuxtLink>
        </li>
      </ol>
      <p v-else class="text-sm text-muted">No members yet.</p>
    </section>

    <div v-if="repo.kind !== 'virtual'">
      <UButton :to="browseHref" label="Browse crates" variant="outline" color="neutral" />
    </div>

    <section aria-labelledby="danger-heading" class="flex flex-col gap-3 border-t border-default pt-6">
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

    <UModal v-model:open="confirmingDelete" title="Delete repository?">
      <template #body>
        <p class="text-sm">
          Delete <strong>{{ repo.name }}</strong>? This cannot be undone.
        </p>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton label="Cancel" variant="ghost" color="neutral" @click="confirmingDelete = false" />
          <UButton
            label="Delete"
            color="error"
            :loading="deleting"
            @click="remove"
          />
        </div>
      </template>
    </UModal>
  </div>
</template>
