<script setup lang="ts">
import type { Settings } from '~/types'

const api = useApi()
const toastError = useToastError()
const toast = useToast()

const READ_WARNING = 'Anyone who can reach this server can read private crates.'
const HTTPS_HINT =
  'An https public URL makes the session cookie Secure: signing in over plain http will stop working.'

const publicUrl = ref('')
const requireAuth = ref(true)
const urlError = ref('')
const loading = ref(true)
const failed = ref(false)
const saving = ref(false)

// The cookie is marked Secure when the public URL is https, so the hint follows the field as it is typed.
const httpsUrl = computed(() => /^https:\/\//i.test(publicUrl.value))

function applySettings(current: Settings) {
  publicUrl.value = current.public_url ?? ''
  requireAuth.value = current.require_auth_for_read
}

async function load() {
  loading.value = true
  failed.value = false
  try {
    applySettings(await api.get<Settings>('/api/v1/admin/settings'))
  } catch (err) {
    failed.value = true
    toastError(err)
  } finally {
    loading.value = false
  }
}

onMounted(load)

// An empty value clears the public URL. Otherwise it must be http or https with no trailing space.
function urlProblem(text: string): string {
  if (text === '') return ''
  if (/\s$/.test(text)) return 'Remove the spaces at the end of the URL.'
  try {
    const url = new URL(text)
    if (url.protocol === 'http:' || url.protocol === 'https:') return ''
  } catch {
    // Fall through to the message below.
  }
  return 'Enter an http or https URL.'
}

async function save() {
  urlError.value = urlProblem(publicUrl.value)
  if (urlError.value) return

  saving.value = true
  try {
    const body: Settings = {
      public_url: publicUrl.value === '' ? null : publicUrl.value,
      require_auth_for_read: requireAuth.value,
    }
    applySettings(await api.put<Settings>('/api/v1/admin/settings', body))
    toast.add({ title: 'Settings saved', color: 'success' })
  } catch (err) {
    toastError(err)
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <div class="flex max-w-2xl flex-col gap-6">
    <div>
      <h1>Settings</h1>
      <p class="mt-1 text-sm text-[#8c9aa9]">
        Runtime server address and read authentication policy.
      </p>
    </div>

    <p v-if="loading" class="text-sm text-[#8c9aa9]">Loading…</p>
    <p v-else-if="failed" class="text-sm text-[#f06b6b]">The settings could not be loaded.</p>

    <form v-else class="flex flex-col gap-6 rounded-md border border-[#253244] bg-[#121b27] p-5" novalidate @submit.prevent="save">
      <UFormField
        label="Public URL"
        name="public_url"
        description="The address clients use to reach this server. Setup uses it in the cargo configuration. Leave empty to use the address this page was opened from."
        :error="urlError || undefined"
        :hint="httpsUrl ? HTTPS_HINT : undefined"
      >
        <UInput
          v-model="publicUrl"
          name="public_url"
          type="url"
          placeholder="https://curator.example"
          class="w-full"
          autocomplete="off"
          spellcheck="false"
        />
        <p class="mt-2 text-xs text-[#8c9aa9]">
          If you use GitHub sign-in, update the GitHub App's callback URL when you change this.
        </p>
      </UFormField>

      <div class="flex flex-col gap-3 border-t border-[#253244] pt-5">
        <USwitch
          v-model="requireAuth"
          name="require_auth_for_read"
          label="Require a token to read"
          description="Crate downloads and index requests need a read token."
        />
        <div
          v-if="!requireAuth"
          role="status"
          class="flex items-start gap-3 rounded-[2px] border border-[#d9a441]/35 bg-[#1f2c3c] px-4 py-3 text-sm text-[#e8ecf0]"
        >
          <UIcon
            name="i-lucide-triangle-alert"
            class="mt-0.5 size-4 shrink-0 text-[#d9a441]"
            aria-hidden="true"
          />
          <span>{{ READ_WARNING }}</span>
        </div>
      </div>

      <div>
        <UButton type="submit" label="Save settings" :loading="saving" />
      </div>
    </form>
  </div>
</template>
