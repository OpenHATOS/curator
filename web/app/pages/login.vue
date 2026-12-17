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
  <main class="flex min-h-screen items-center justify-center p-6">
    <UCard class="w-full max-w-sm">
      <template #header>
        <h1 class="text-xl font-semibold">Sign in to Curator</h1>
      </template>
      <div class="flex flex-col gap-4">
        <UAlert
          v-if="expired"
          color="warning"
          variant="subtle"
          title="Your session ended. Sign in again."
          role="status"
        />

        <p v-if="methods === null && !methodsFailed" class="text-sm text-muted">Loading…</p>
        <p v-if="noMethods" class="text-sm text-error">
          No sign-in method is enabled on this server. Ask the administrator to check the server configuration.
        </p>

        <a
          v-if="showGithub"
          :href="githubHref"
          class="inline-flex w-full items-center justify-center rounded-md bg-primary px-4 py-2 text-sm font-medium text-inverted hover:opacity-90 focus-visible:ring-2 focus-visible:ring-primary"
        >
          Sign in with GitHub
        </a>

        <details v-if="showPassword" :open="!showGithub" class="flex flex-col gap-4">
          <summary class="cursor-pointer text-sm text-muted hover:underline">
            Sign in with the admin password
          </summary>
          <form class="flex flex-col gap-4 pt-2" @submit.prevent="submit">
            <UAlert
              v-if="invalid"
              color="error"
              variant="subtle"
              title="Invalid username or password"
              role="alert"
            />
            <UFormField label="Username" name="username" required>
              <UInput
                v-model="username"
                name="username"
                autocomplete="username"
                class="w-full"
                required
              />
            </UFormField>
            <UFormField label="Password" name="password" required>
              <UInput
                v-model="password"
                name="password"
                type="password"
                autocomplete="current-password"
                class="w-full"
                required
              />
            </UFormField>
            <UButton type="submit" label="Sign in" block :loading="pending" />
          </form>
        </details>
      </div>
    </UCard>
  </main>
</template>
