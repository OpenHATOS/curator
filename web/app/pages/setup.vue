<script setup lang="ts">
import { ApiError } from '~/composables/useApi'
import type { Repo, Settings } from '~/types'

const api = useApi()
const toastError = useToastError()
const toast = useToast()
const { isOwner, load: loadMe } = useMe()

const DEFAULT_REPO = 'rust'
const REGISTRY_NAME = /^[A-Za-z0-9_-]+$/

const virtualRepos = ref<string[]>([])
const virtualRepo = ref(DEFAULT_REPO)
const registryName = ref('curator')
const publicUrl = ref<string | null>(null)
const loading = ref(true)
const failed = ref(false)

async function loadSettingsIfOwner(): Promise<Settings | null> {
  if (!isOwner.value) return null
  try {
    return await api.get<Settings>('/api/v1/admin/settings')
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
    const [repos, settings] = await Promise.all([
      api.get<Repo[]>('/api/v1/admin/repos'),
      loadSettingsIfOwner(),
    ])
    virtualRepos.value = repos.filter((repo) => repo.kind === 'virtual').map((repo) => repo.name)
    // Keep the default when it exists, otherwise use the first virtual repo.
    if (!virtualRepos.value.includes(virtualRepo.value) && virtualRepos.value.length > 0) {
      virtualRepo.value = virtualRepos.value[0]!
    }
    publicUrl.value = settings?.public_url || null
  } catch (err) {
    failed.value = true
    toastError(err)
  } finally {
    loading.value = false
  }
}

onMounted(load)

const base = computed(() => publicUrl.value ?? window.location.origin)

// Cargo reserves the source name crates-io for crates.io, so a registry with that name would clash with it.
const registryError = computed(() => {
  if (!REGISTRY_NAME.test(registryName.value)) return 'Use letters, digits, hyphens or underscores.'
  if (registryName.value.toLowerCase() === 'crates-io') {
    return 'crates-io is reserved for crates.io. Choose another name.'
  }
  return ''
})

const snippet = computed(() =>
  buildCargoSnippet({
    base: base.value,
    virtualRepo: virtualRepo.value,
    registryName: registryName.value,
  }),
)

async function copy(text: string, label: string) {
  try {
    await navigator.clipboard.writeText(text)
    toast.add({ title: `${label} copied`, color: 'success' })
  } catch {
    toast.add({ title: `Could not copy the ${label.toLowerCase()}`, color: 'error' })
  }
}
</script>

<template>
  <div class="flex max-w-3xl flex-col gap-8">
    <div>
      <h1 class="text-2xl font-semibold">Setup</h1>
      <p class="mt-1 text-sm text-muted">
        Add this to a project so cargo uses a virtual repo from curator.
      </p>
    </div>

    <p v-if="loading" class="text-muted">Loading…</p>
    <p v-else-if="failed" class="text-error">The setup details could not be loaded.</p>

    <template v-else>
      <p v-if="virtualRepos.length === 0" class="text-muted">
        There are no virtual repositories yet.
        <NuxtLink to="/repos/new" class="underline focus-visible:ring-2 focus-visible:ring-primary">
          Create one
        </NuxtLink>
        first.
      </p>

      <form v-else class="grid gap-4 sm:grid-cols-2" novalidate @submit.prevent>
        <label class="flex flex-col gap-1.5">
          <span class="text-sm font-medium">Virtual repository</span>
          <select
            v-model="virtualRepo"
            name="virtual_repo"
            class="rounded-md border border-default bg-default px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-primary"
          >
            <option v-for="repo in virtualRepos" :key="repo" :value="repo">{{ repo }}</option>
          </select>
        </label>
        <UFormField label="Registry name" name="registry_name" :error="registryError || undefined">
          <UInput v-model="registryName" name="registry_name" class="w-full" autocomplete="off" />
        </UFormField>
      </form>

      <template v-if="virtualRepos.length > 0 && !registryError">
        <p class="text-sm text-muted">
          Base URL: <span class="font-mono break-all">{{ base }}</span>
        </p>

        <section aria-labelledby="config-heading" class="flex flex-col gap-2">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <h2 id="config-heading" class="font-semibold">.cargo/config.toml</h2>
            <UButton
              label="Copy"
              aria-label="Copy the cargo config"
              icon="i-lucide-copy"
              variant="outline"
              color="neutral"
              size="sm"
              @click="copy(snippet.config, 'Config')"
            />
          </div>
          <pre class="overflow-x-auto rounded-md border border-default bg-elevated p-4 text-sm"><code>{{ snippet.config }}</code></pre>
        </section>

        <section aria-labelledby="login-heading" class="flex flex-col gap-2">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <h2 id="login-heading" class="font-semibold">Log in</h2>
            <UButton
              label="Copy"
              aria-label="Copy the login command"
              icon="i-lucide-copy"
              variant="outline"
              color="neutral"
              size="sm"
              @click="copy(snippet.login, 'Login command')"
            />
          </div>
          <pre class="overflow-x-auto rounded-md border border-default bg-elevated p-4 text-sm"><code>{{ snippet.login }}</code></pre>
        </section>

        <ul class="flex list-disc flex-col gap-1 pl-5 text-sm text-muted">
          <li v-for="note in snippet.notes" :key="note">{{ note }}</li>
        </ul>

        <p class="text-sm">
          For CI, <NuxtLink to="/tokens?create=read" class="underline focus-visible:ring-2 focus-visible:ring-primary">create a read token</NuxtLink>.
        </p>
      </template>
    </template>
  </div>
</template>
