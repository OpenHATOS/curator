<script setup lang="ts">
import type { CreateRepo, Repo, UpdateRepo } from '~/types'

const api = useApi()
const toastError = useToastError()
const { isOwner, load: loadMe } = useMe()
const pending = ref(false)

onMounted(async () => {
  await loadMe()
  if (!isOwner.value) {
    await navigateTo('/repos')
  }
})

async function create(payload: CreateRepo | UpdateRepo) {
  pending.value = true
  try {
    const repo = await api.post<Repo>('/api/v1/admin/repos', payload)
    await navigateTo(`/repos/${encodeURIComponent(repo.name)}`)
  } catch (err) {
    toastError(err)
  } finally {
    pending.value = false
  }
}
</script>

<template>
  <div v-if="isOwner" class="flex max-w-xl flex-col gap-6">
    <div>
      <NuxtLink
        to="/repos"
        class="inline-flex items-center gap-1.5 text-sm text-[var(--ui-text-muted)] hover:text-[var(--ui-text-highlighted)] hover:underline"
      >
        <UIcon name="i-lucide-arrow-left" class="size-3.5" aria-hidden="true" />
        <span>Repositories</span>
      </NuxtLink>
      <h1 class="mt-2">New repository</h1>
    </div>
    <div class="rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] p-5">
      <RepoForm mode="create" :pending="pending" @submit="create" />
    </div>
  </div>
</template>
