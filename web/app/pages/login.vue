<script setup lang="ts">
import type { AuthMethods, Me } from '~/types'

definePageMeta({ layout: false })

const route = useRoute()
const api = useApi()
const toastError = useToastError()
const me = useState<Me | null>('me', () => null)

const methods = ref<AuthMethods | null>(null)
const methodsFailed = ref(false)
const username = ref('')
const password = ref('')
const pending = ref(false)
const invalid = ref(false)

const expired = computed(() => route.query.reason === 'expired')

// The button is a plain link, not a fetch: the browser must follow the redirect to GitHub.
const githubHref = computed(
  () => `/api/v1/auth/github/start?next=${encodeURIComponent(safeNext(route.query.next))}`,
)

const showGithub = computed(() => methods.value?.github === true)
// When the methods cannot be loaded, the password form stays as the fallback.
const showPassword = computed(() => (methods.value ? methods.value.password : methodsFailed.value))
const noMethods = computed(() => methods.value !== null && !methods.value.github && !methods.value.password)

async function loadMethods() {
  try {
    methods.value = await api.get<AuthMethods>('/api/v1/auth/methods')
  } catch (err) {
    methodsFailed.value = true
    toastError(err)
  }
}

onMounted(loadMethods)

async function submit() {
  pending.value = true
  invalid.value = false
  try {
    me.value = await api.post<Me>('/api/v1/auth/login', {
      username: username.value,
      password: password.value,
    })
    await navigateTo(safeNext(route.query.next))
  } catch (err) {
    if (err instanceof ApiError && err.status === 401) {
      invalid.value = true
      password.value = ''
    } else {
      toastError(err)
    }
  } finally {
    pending.value = false
  }
}
</script>

<template>
  <main class="flex min-h-screen items-center justify-center bg-[var(--gallery-wall)] p-6">
    <div class="w-full max-w-sm rounded-[2px] bg-[var(--label-bg)] p-6 text-[var(--label-ink)] shadow-[0_20px_48px_rgba(7,12,18,0.5)]">
      <div>
        <h1 class="text-[1.375rem] font-bold tracking-[-0.01em] text-[var(--label-ink)]">Sign in to curator</h1>
        <p class="mt-1 text-[13px] text-[var(--label-muted)]">OpenHATOS cargo registry</p>
      </div>

      <div class="mt-4 flex flex-col gap-4 border-t border-[var(--label-rule)] pt-4">
        <StatusNotice v-if="expired" icon="i-lucide-info">
          <span>Your session ended. Sign in again.</span>
        </StatusNotice>

        <p v-if="methods === null && !methodsFailed" class="text-sm text-[var(--label-subtle)]">Loading…</p>
        <p v-if="noMethods" class="text-sm font-medium text-[var(--label-red)]">
          No sign-in method is enabled on this server. Ask the administrator to check the server configuration.
        </p>

        <a
          v-if="showGithub"
          :href="githubHref"
          class="inline-flex w-full items-center justify-center gap-2 rounded-md bg-[var(--label-ink)] px-4 py-2.5 text-sm font-semibold text-[var(--ui-text-highlighted)] transition-colors duration-150 hover:bg-[var(--gallery-elevated)] focus-visible:outline-2 focus-visible:outline-[var(--ui-warning)] focus-visible:outline-offset-2"
        >
          <UIcon name="i-lucide-git-branch" class="size-4" aria-hidden="true" />
          <span>Sign in with GitHub</span>
        </a>

        <component
          :is="showGithub ? 'details' : 'div'"
          v-if="showPassword"
          class="group flex flex-col gap-4"
        >
          <summary
            v-if="showGithub"
            class="flex cursor-pointer list-none items-center gap-1.5 text-sm font-medium text-[var(--label-muted)] hover:text-[var(--label-ink)] hover:underline [&::-webkit-details-marker]:hidden"
          >
            <UIcon
              name="i-lucide-chevron-right"
              class="size-4 shrink-0 transition-transform duration-150 group-open:rotate-90"
              aria-hidden="true"
            />
            <span>Sign in with the admin password</span>
          </summary>
          <form class="flex flex-col gap-4" :class="showGithub ? 'pt-3' : ''" @submit.prevent="submit">
            <div
              v-if="invalid"
              role="alert"
              class="flex items-start gap-2.5 rounded-[2px] border border-[var(--label-red)]/35 bg-[var(--color-refusal-100)] px-3 py-2.5 text-sm text-[var(--color-refusal-800)]"
            >
              <UIcon name="i-lucide-circle-alert" class="mt-0.5 size-4 shrink-0 text-[var(--label-red)]" aria-hidden="true" />
              <span>Invalid username or password</span>
            </div>

            <label class="flex flex-col gap-1.5">
              <span class="text-xs font-semibold text-[var(--label-muted)]">Username</span>
              <input
                v-model="username"
                name="username"
                type="text"
                autocomplete="username"
                required
                class="h-9 w-full rounded-md border border-[var(--label-input-border)] bg-white px-3 text-sm text-[var(--label-ink)] placeholder:text-[var(--label-input-placeholder)] focus:border-[var(--label-ink)] focus:outline-none"
              >
            </label>

            <label class="flex flex-col gap-1.5">
              <span class="text-xs font-semibold text-[var(--label-muted)]">Password</span>
              <input
                v-model="password"
                name="password"
                type="password"
                autocomplete="current-password"
                required
                class="h-9 w-full rounded-md border border-[var(--label-input-border)] bg-white px-3 text-sm text-[var(--label-ink)] placeholder:text-[var(--label-input-placeholder)] focus:border-[var(--label-ink)] focus:outline-none"
              >
            </label>

            <button
              type="submit"
              :disabled="pending"
              class="inline-flex h-9 w-full items-center justify-center rounded-md bg-[var(--label-ink)] px-4 text-sm font-semibold text-[var(--ui-text-highlighted)] transition-colors duration-150 hover:bg-[var(--gallery-elevated)] disabled:opacity-60"
            >
              {{ pending ? 'Signing in…' : 'Sign in' }}
            </button>
          </form>
        </component>
      </div>
    </div>
  </main>
</template>
