<script setup lang="ts">
import { ApiError } from '~/composables/useApi'
import type { Repo } from '~/types'

const route = useRoute()
const { me, isOwner, load, clear } = useMe()
const api = useApi()
const toastError = useToastError()

const repos = ref<Repo[]>([])
const virtualRepos = computed(() => repos.value.filter((repo) => repo.kind === 'virtual'))
const precedenceTo = computed(() =>
  virtualRepos.value.length === 1
    ? `/repos/${encodeURIComponent(virtualRepos.value[0]!.name)}#members`
    : '/repos',
)

interface NavItem {
  label: string
  to: string
  icon: string
  ownerOnly: boolean
}

interface NavSection {
  heading: string | null
  items: NavItem[]
}

const sections = computed<NavSection[]>(() => [
  {
    heading: null,
    items: [
      { label: 'Overview', to: '/', icon: 'i-lucide-layout-grid', ownerOnly: false },
      { label: 'Crates', to: '/crates', icon: 'i-lucide-package', ownerOnly: false },
      { label: 'Repositories', to: '/repos', icon: 'i-lucide-database', ownerOnly: false },
      { label: 'Precedence', to: precedenceTo.value, icon: 'i-lucide-list-ordered', ownerOnly: false },
    ],
  },
  {
    heading: 'Access',
    items: [
      { label: 'Tokens', to: '/tokens', icon: 'i-lucide-key-round', ownerOnly: false },
      { label: 'Audit log', to: '/audit', icon: 'i-lucide-scroll-text', ownerOnly: true },
    ],
  },
  {
    heading: 'Server',
    items: [
      { label: 'Cargo setup', to: '/setup', icon: 'i-lucide-terminal', ownerOnly: false },
      { label: 'Curation', to: '/curation', icon: 'i-lucide-shield-check', ownerOnly: true },
      { label: 'Settings', to: '/settings', icon: 'i-lucide-settings', ownerOnly: true },
    ],
  },
])

const visibleSections = computed(() =>
  sections.value
    .map((section) => ({
      heading: section.heading,
      items: section.items.filter((item) => !item.ownerOnly || isOwner.value),
    }))
    .filter((section) => section.items.length > 0),
)

const mobileNavOpen = ref(false)
const searchQuery = ref(typeof route.query.q === 'string' ? route.query.q : '')
const searchInput = ref<HTMLInputElement | null>(null)

watch(
  () => route.fullPath,
  () => {
    mobileNavOpen.value = false
    if (route.path === '/crates') {
      searchQuery.value = typeof route.query.q === 'string' ? route.query.q : ''
    }
  },
)

function isLinkActive(item: NavItem): boolean {
  const base = item.to.split('#')[0]!
  if (base === '/') return route.path === '/'
  if (item.label === 'Precedence') {
    return base !== '/repos' && route.path === base
  }
  const precedenceBase = precedenceTo.value.split('#')[0]!
  if (item.label === 'Repositories' && precedenceBase !== '/repos' && route.path === precedenceBase) {
    return false
  }
  return route.path === base || route.path.startsWith(`${base}/`)
}

async function submitSearch() {
  const trimmed = searchQuery.value.trim()
  mobileNavOpen.value = false
  if (trimmed) {
    await navigateTo({ path: '/crates', query: { q: trimmed } })
  } else {
    await navigateTo('/crates')
  }
}

function onGlobalKeydown(event: KeyboardEvent) {
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
    event.preventDefault()
    searchInput.value?.focus()
    searchInput.value?.select()
  } else if (event.key === 'Escape' && mobileNavOpen.value) {
    mobileNavOpen.value = false
  }
}

onMounted(() => {
  load()
  api.get<Repo[]>('/api/v1/admin/repos').then((list) => {
    repos.value = list
  }).catch(() => {})
  window.addEventListener('keydown', onGlobalKeydown)
})

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onGlobalKeydown)
})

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
  <div class="flex min-h-screen flex-col bg-[var(--gallery-wall)] text-[var(--ui-text)]">
    <header class="sticky top-0 z-30 flex h-[52px] shrink-0 items-center gap-3 border-b border-[var(--gallery-border)] bg-[var(--gallery-chrome)] px-4 lg:px-6">
      <button
        type="button"
        class="inline-flex size-8 items-center justify-center rounded-md text-[var(--ui-text-toned)] transition-colors duration-150 hover:bg-[var(--gallery-elevated)] hover:text-[var(--ui-text-highlighted)] md:hidden"
        aria-label="Toggle navigation menu"
        :aria-expanded="mobileNavOpen"
        aria-controls="mobile-nav-drawer"
        @click="mobileNavOpen = !mobileNavOpen"
      >
        <UIcon :name="mobileNavOpen ? 'i-lucide-x' : 'i-lucide-menu'" class="size-4" />
      </button>

      <NuxtLink
        to="/"
        class="flex shrink-0 items-baseline gap-2 rounded-sm text-[var(--ui-text-highlighted)] no-underline"
      >
        <span class="text-[17px] font-bold tracking-[0.01em]">curator</span>
        <span class="hidden text-xs font-medium text-[var(--ui-text-muted)] sm:inline">OpenHATOS</span>
      </NuxtLink>

      <form
        role="search"
        aria-label="Find a crate"
        class="ml-auto hidden items-center sm:flex"
        @submit.prevent="submitSearch"
      >
        <div class="relative flex items-center">
          <UIcon
            name="i-lucide-search"
            class="pointer-events-none absolute left-2.5 size-3.5 text-[var(--ui-text-muted)]"
            aria-hidden="true"
          />
          <input
            ref="searchInput"
            v-model="searchQuery"
            type="search"
            name="global_q"
            aria-label="Find a crate"
            placeholder="Find a crate…"
            autocomplete="off"
            class="h-8 w-56 rounded-md border border-[var(--gallery-border-strong)] bg-[var(--gallery-panel)] pr-10 pl-8 text-[13px] text-[var(--ui-text-highlighted)] placeholder:text-[var(--ui-text-muted)] focus:border-[var(--ui-warning)] focus:outline-none md:w-72 lg:w-88"
          >
          <kbd
            aria-hidden="true"
            class="pointer-events-none absolute right-2 rounded border border-[var(--gallery-border-strong)] px-1 py-0.5 font-sans text-[10px] leading-none text-[var(--ui-text-muted)]"
          >
            ⌘K
          </kbd>
        </div>
      </form>

      <div class="ml-auto flex items-center gap-3 sm:ml-4">
        <div
          v-if="me"
          data-testid="identity-badge"
          class="flex items-center gap-1.5 text-[13px] text-[var(--ui-text-toned)]"
        >
          <span class="max-w-28 truncate font-semibold text-[var(--color-gallery-100)] sm:max-w-none">{{ me.username }}</span>
          <span aria-hidden="true" class="text-[var(--color-gallery-500)]">·</span>
          <span>{{ me.role }}</span>
        </div>

        <UButton
          label="Logout"
          icon="i-lucide-log-out"
          variant="outline"
          color="neutral"
          size="xs"
          @click="logout"
        />
      </div>
    </header>

    <div class="flex min-h-0 w-full min-w-0 flex-1">
      <aside class="hidden w-[212px] shrink-0 flex-col border-r border-[var(--gallery-border)] bg-[var(--gallery-panel)] px-3 py-5 md:flex">
        <nav aria-label="Main" class="flex flex-col gap-0.5">
          <template v-for="(section, sIdx) in visibleSections" :key="section.heading ?? sIdx">
            <div
              v-if="section.heading"
              class="mt-4 mb-1.5 px-3 text-[11px] font-medium tracking-[0.08em] text-[var(--gallery-nav-heading)] uppercase"
            >
              {{ section.heading }}
            </div>
            <NuxtLink
              v-for="link in section.items"
              :key="link.label"
              :to="link.to"
              class="flex items-center gap-2.5 rounded-md px-3 py-1.5 text-sm transition-colors duration-150"
              :class="
                isLinkActive(link)
                  ? 'bg-[var(--gallery-elevated)] font-medium text-[var(--ui-text-highlighted)]'
                  : 'text-[var(--ui-text-toned)] hover:bg-[var(--gallery-elevated)]/60 hover:text-[var(--ui-text-highlighted)]'
              "
            >
              <UIcon :name="link.icon" class="size-4 shrink-0" aria-hidden="true" />
              <span>{{ link.label }}</span>
            </NuxtLink>
          </template>
        </nav>
      </aside>

      <!-- Mobile drawer (< 768px) -->
      <div
        v-if="mobileNavOpen"
        id="mobile-nav-drawer"
        class="fixed inset-x-0 top-[52px] bottom-0 z-40 flex md:hidden"
      >
        <div class="flex w-64 max-w-[85vw] flex-col gap-4 overflow-y-auto border-r border-[var(--gallery-border)] bg-[var(--gallery-panel)] px-3 py-4 shadow-xl">
          <form role="search" aria-label="Find a crate" class="sm:hidden" @submit.prevent="submitSearch">
            <div class="relative flex items-center">
              <UIcon
                name="i-lucide-search"
                class="pointer-events-none absolute left-2.5 size-3.5 text-[var(--ui-text-muted)]"
                aria-hidden="true"
              />
              <input
                v-model="searchQuery"
                type="search"
                name="mobile_q"
                aria-label="Find a crate"
                placeholder="Find a crate…"
                autocomplete="off"
                class="h-9 w-full rounded-md border border-[var(--gallery-border-strong)] bg-[var(--gallery-wall)] pr-3 pl-8 text-sm text-[var(--ui-text-highlighted)] placeholder:text-[var(--ui-text-muted)] focus:border-[var(--ui-warning)] focus:outline-none"
              >
            </div>
          </form>

          <nav aria-label="Mobile navigation" class="flex flex-col gap-0.5">
            <template v-for="(section, sIdx) in visibleSections" :key="section.heading ?? sIdx">
              <div
                v-if="section.heading"
                class="mt-4 mb-1.5 px-3 text-[11px] font-medium tracking-[0.08em] text-[var(--gallery-nav-heading)] uppercase"
              >
                {{ section.heading }}
              </div>
              <NuxtLink
                v-for="link in section.items"
                :key="link.label"
                :to="link.to"
                class="flex items-center gap-2.5 rounded-md px-3 py-2 text-sm transition-colors duration-150"
                :class="
                  isLinkActive(link)
                    ? 'bg-[var(--gallery-elevated)] font-medium text-[var(--ui-text-highlighted)]'
                    : 'text-[var(--ui-text-toned)] hover:bg-[var(--gallery-elevated)]/60 hover:text-[var(--ui-text-highlighted)]'
                "
              >
                <UIcon :name="link.icon" class="size-4 shrink-0" aria-hidden="true" />
                <span>{{ link.label }}</span>
              </NuxtLink>
            </template>
          </nav>
        </div>
        <button
          type="button"
          class="flex-1 bg-black/50"
          aria-label="Close navigation menu"
          @click="mobileNavOpen = false"
        />
      </div>

      <main class="min-w-0 flex-1 overflow-x-clip px-4 py-6 sm:px-6 lg:px-9 lg:py-7">
        <slot />
      </main>
    </div>
  </div>
</template>
