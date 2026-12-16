<script setup lang="ts">
import { ApiError } from '~/composables/useApi'

const { me, isOwner, load, clear } = useMe()
const api = useApi()
const toastError = useToastError()

// Audit and Settings are owner-only. Members do not see them, and the server refuses them anyway.
const links = [
  { label: 'Dashboard', to: '/', ownerOnly: false },
  { label: 'Repositories', to: '/repos', ownerOnly: false },
  { label: 'Crates', to: '/crates', ownerOnly: false },
  { label: 'Tokens', to: '/tokens', ownerOnly: false },
  { label: 'Settings', to: '/settings', ownerOnly: true },
  { label: 'Setup', to: '/setup', ownerOnly: false },
  { label: 'Audit', to: '/audit', ownerOnly: true },
]
const visibleLinks = computed(() => links.filter((link) => !link.ownerOnly || isOwner.value))

onMounted(load)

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
  clear()
  await navigateTo('/login')
}
</script>

<template>
  <div class="flex min-h-screen">
    <aside class="flex w-56 shrink-0 flex-col gap-4 border-r border-default p-4">
      <p class="text-lg font-semibold">Curator</p>
      <nav aria-label="Main" class="flex flex-col gap-1">
        <NuxtLink
          v-for="link in visibleLinks"
          :key="link.to"
          :to="link.to"
          class="rounded-md px-3 py-2 text-sm hover:bg-elevated focus-visible:ring-2 focus-visible:ring-primary"
          active-class="bg-elevated font-medium"
        >
          {{ link.label }}
        </NuxtLink>
      </nav>
      <div class="mt-auto flex flex-col gap-2 text-sm">
        <div v-if="me" class="flex flex-col gap-1">
          <p class="truncate text-muted">Signed in as {{ me.username }}</p>
          <p class="text-muted">Role: {{ me.role }}</p>
        </div>
        <UButton label="Logout" variant="outline" color="neutral" @click="logout" />
      </div>
    </aside>
    <main class="min-w-0 flex-1 p-6">
      <slot />
    </main>
  </div>
</template>
