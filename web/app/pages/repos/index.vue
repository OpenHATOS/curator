<script setup lang="ts">
import type { Repo } from '~/types'

const api = useApi()
const toastError = useToastError()
const { isOwner, load: loadMe } = useMe()

const repos = ref<Repo[]>([])
const loading = ref(true)
const failed = ref(false)

async function load() {
  loading.value = true
  failed.value = false
  try {
    const [, fetchedRepos] = await Promise.all([
      loadMe(),
      api.get<Repo[]>('/api/v1/admin/repos'),
    ])
    repos.value = fetchedRepos
  } catch (err) {
    failed.value = true
    toastError(err)
  } finally {
    loading.value = false
  }
}

onMounted(load)

const kindColor = { remote: 'info', local: 'success', virtual: 'warning' } as const

function summary(repo: Repo): string {
  if (repo.kind === 'remote') return repo.remote?.upstream_index_url ?? ''
  if (repo.kind === 'virtual') return repo.members.length > 0 ? repo.members.join(' → ') : 'No members yet'
  return ''
}
</script>

<template>
  <div class="flex flex-col gap-6">
    <div class="flex flex-wrap items-center justify-between gap-4">
      <h1 class="text-2xl font-semibold">Repositories</h1>
      <UButton v-if="isOwner" to="/repos/new" label="New repository" icon="i-lucide-plus" />
    </div>

    <p v-if="loading && repos.length === 0" class="text-muted">Loading…</p>
    <p v-else-if="failed && repos.length === 0" class="text-error">The repositories could not be loaded.</p>
    <p v-else-if="!loading && repos.length === 0" class="text-muted">No repositories yet.</p>

    <div v-else class="overflow-x-auto">
      <table class="w-full text-left text-sm">
        <caption class="sr-only">All repositories, by name</caption>
        <thead class="text-muted">
          <tr>
            <th scope="col" class="py-2 pr-4 font-medium">Name</th>
            <th scope="col" class="py-2 pr-4 font-medium">Kind</th>
            <th scope="col" class="py-2 pr-4 font-medium">Details</th>
            <th scope="col" class="py-2 font-medium">Created</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="repo in repos" :key="repo.name" class="border-t border-default">
            <td class="py-3 pr-4">
              <NuxtLink
                :to="`/repos/${encodeURIComponent(repo.name)}`"
                class="font-medium hover:underline focus-visible:ring-2 focus-visible:ring-primary"
              >
                {{ repo.name }}
              </NuxtLink>
            </td>
            <td class="py-3 pr-4">
              <UBadge :label="repo.kind" :color="kindColor[repo.kind]" variant="subtle" />
            </td>
            <td class="py-3 pr-4 break-all text-muted">{{ summary(repo) }}</td>
            <td class="py-3 whitespace-nowrap"><RelativeTime :at="repo.created_at" /></td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</template>
