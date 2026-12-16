<script setup lang="ts">
import type { Me } from '~/types'
import { ApiError } from '~/composables/useApi'

const me = useState<Me | null>('me', () => null)
const api = useApi()
const toastError = useToastError()

const links = [
  { label: 'Dashboard', to: '/' },
  { label: 'Repositories', to: '/repos' },
  { label: 'Crates', to: '/crates' },
  { label: 'Tokens', to: '/tokens' },
  { label: 'Settings', to: '/settings' },
  { label: 'Setup', to: '/setup' },
  { label: 'Audit', to: '/audit' },
]

async function logout() {
  try {
    await api.post('/api/v1/auth/logout', {})
  } catch (err) {
    if (!(err instanceof ApiError && err.status === 401)) {
      toastError(err)
      return
    }
    // A 401 means the session is already gone on the server, so signing out here is correct.
  }
  me.value = null
  await navigateTo('/login')
}
</script>

<template>
  <div class="flex min-h-screen">
    <aside class="flex w-56 shrink-0 flex-col gap-4 border-r border-default p-4">
      <p class="text-lg font-semibold">Curator</p>
      <nav aria-label="Main" class="flex flex-col gap-1">
        <NuxtLink
          v-for="link in links"
          :key="link.to"
          :to="link.to"
          class="rounded-md px-3 py-2 text-sm hover:bg-elevated focus-visible:ring-2 focus-visible:ring-primary"
          active-class="bg-elevated font-medium"
        >
          {{ link.label }}
        </NuxtLink>
      </nav>
      <div class="mt-auto flex flex-col gap-2 text-sm">
        <p v-if="me" class="truncate text-muted">Signed in as {{ me.username }}</p>
        <UButton label="Logout" variant="outline" color="neutral" @click="logout" />
      </div>
    </aside>
    <main class="min-w-0 flex-1 p-6">
      <slot />
    </main>
  </div>
</template>
