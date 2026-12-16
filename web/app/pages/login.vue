<script setup lang="ts">
import type { Me } from '~/types'

definePageMeta({ layout: false })

const route = useRoute()
const api = useApi()
const toastError = useToastError()
const me = useState<Me | null>('me', () => null)

const username = ref('')
const password = ref('')
const pending = ref(false)
const invalid = ref(false)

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
      <form class="flex flex-col gap-4" @submit.prevent="submit">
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
    </UCard>
  </main>
</template>
