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
      <NuxtLink to="/repos" class="text-sm text-muted hover:underline">← Repositories</NuxtLink>
      <h1 class="mt-2 text-2xl font-semibold">New repository</h1>
    </div>
    <RepoForm mode="create" :pending="pending" @submit="create" />
  </div>
</template>
