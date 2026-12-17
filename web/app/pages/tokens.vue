<script setup lang="ts">
import type { CreateToken, CreatedToken, Scope, TokenInfo } from '~/types'

const route = useRoute()
const api = useApi()
const toastError = useToastError()
const toast = useToast()
const { isOwner, load: loadMe } = useMe()

const SCOPES: Scope[] = ['read', 'publish', 'admin']
// A member can create only read tokens. The server enforces this; the form offers only what it accepts.
const availableScopes = computed<Scope[]>(() => (isOwner.value ? SCOPES : ['read']))

const tokens = ref<TokenInfo[]>([])
const loading = ref(true)
const failed = ref(false)

async function load() {
  loading.value = true
  failed.value = false
  try {
    tokens.value = await api.get<TokenInfo[]>('/api/v1/admin/tokens')
  } catch (err) {
    failed.value = true
    toastError(err)
  } finally {
    loading.value = false
  }
}

onMounted(load)
onMounted(loadMe)

// Create modal. The secret lives only in `created`, which is cleared when the modal closes.
const creating = ref(false)
const created = ref<CreatedToken | null>(null)
const name = ref('')
const scopes = ref<Scope[]>(['read'])
const expiresOn = ref('')
const nameError = ref('')
const scopeError = ref('')
const expiryError = ref('')
const pending = ref(false)

const createTitle = computed(() => (created.value ? 'Token created' : 'Create token'))

function openCreate() {
  name.value = ''
  scopes.value = ['read']
  expiresOn.value = ''
  nameError.value = ''
  scopeError.value = ''
  expiryError.value = ''
  created.value = null
  creating.value = true
}

function closeCreate() {
  creating.value = false
  created.value = null
}

// `/tokens?create=read` (linked from the Setup page) opens the modal with read preset.
watch(
  () => route.query.create,
  (value) => {
    if (value === 'read') openCreate()
  },
  { immediate: true },
)

function todayUtc(): string {
  return new Date().toISOString().slice(0, 10)
}

// The date input gives a calendar day. The token stops at the end of that day in UTC.
function endOfDayUtc(day: string): string {
  return `${day}T23:59:59Z`
}

async function create() {
  const trimmed = name.value.trim()
  nameError.value = trimmed === '' ? 'Enter a name for the token.' : ''
  scopeError.value = scopes.value.length === 0 ? 'Choose at least one scope.' : ''
  expiryError.value =
    expiresOn.value !== '' && expiresOn.value < todayUtc() ? 'Choose today or a later date.' : ''
  if (nameError.value || scopeError.value || expiryError.value) return

  const body: CreateToken = {
    name: trimmed,
    scopes: availableScopes.value.filter((scope) => scopes.value.includes(scope)),
  }
  if (expiresOn.value !== '') body.expires_at = endOfDayUtc(expiresOn.value)

  pending.value = true
  try {
    created.value = await api.post<CreatedToken>('/api/v1/admin/tokens', body)
    await load()
  } catch (err) {
    toastError(err)
  } finally {
    pending.value = false
  }
}

async function copyToken() {
  if (!created.value) return
  try {
    await navigator.clipboard.writeText(created.value.token)
    toast.add({ title: 'Token copied', color: 'success' })
  } catch {
    toast.add({ title: 'Could not copy the token', color: 'error' })
  }
}

// Revoke asks the user to type the token name first.
const revokeOpen = ref(false)
const revokeTarget = ref<TokenInfo | null>(null)
const revoking = ref(false)
const revokeName = computed(() => revokeTarget.value?.name ?? '')

function askRevoke(token: TokenInfo) {
  revokeTarget.value = token
  revokeOpen.value = true
}

async function revoke() {
  const target = revokeTarget.value
  if (!target) return
  revoking.value = true
  try {
    await api.del(`/api/v1/admin/tokens/${target.id}`)
    toast.add({ title: 'Token revoked', color: 'success' })
    revokeOpen.value = false
    await load()
  } catch (err) {
    toastError(err)
    revokeOpen.value = false
  } finally {
    revoking.value = false
  }
}

function scopeColor(scope: Scope): 'neutral' | 'success' {
  if (scope === 'publish') return 'success'
  return 'neutral'
}

function scopeVariant(scope: Scope): 'solid' | 'subtle' {
  return scope === 'admin' ? 'solid' : 'subtle'
}
</script>

<template>
  <div class="flex w-full min-w-0 max-w-6xl flex-col gap-6">
    <div class="flex flex-wrap items-center justify-between gap-4">
      <div>
        <h1>Tokens</h1>
        <p class="mt-1 text-sm text-[var(--ui-text-muted)]">
          API tokens for cargo CLI logins and CI pipelines.
        </p>
      </div>
      <UButton label="New token" icon="i-lucide-plus" @click="openCreate" />
    </div>

    <p v-if="loading && tokens.length === 0" class="text-sm text-[var(--ui-text-muted)]">Loading…</p>
    <p v-else-if="failed && tokens.length === 0" class="text-sm text-[var(--ui-error)]">
      The tokens could not be loaded.
    </p>
    <p v-else-if="tokens.length === 0" class="rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] px-4 py-4 text-sm text-[var(--ui-text-muted)]">
      No tokens yet.
    </p>

    <div v-else class="relative w-full min-w-0 overflow-x-auto rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)]">
      <table class="w-full text-left text-sm">
        <caption class="sr-only">Active API tokens</caption>
        <thead class="border-b border-[var(--gallery-border)] text-xs text-[var(--ui-text-muted)]">
          <tr>
            <th scope="col" class="px-4 py-2.5 font-medium">Name</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Scopes</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Created by</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Created</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Last used</th>
            <th scope="col" class="px-4 py-2.5 font-medium">Expires</th>
            <th scope="col" class="px-4 py-2.5 text-right font-medium"><span class="sr-only">Actions</span></th>
          </tr>
        </thead>
        <tbody class="divide-y divide-[var(--gallery-border)]">
          <tr v-for="token in tokens" :key="token.id" class="hover:bg-[var(--gallery-elevated)]/40">
            <td class="px-4 py-2.5 font-medium text-[var(--ui-text-highlighted)] break-all">{{ token.name }}</td>
            <td class="px-4 py-2.5">
              <div class="flex flex-wrap gap-1">
                <UBadge
                  v-for="scope in token.scopes"
                  :key="scope"
                  :label="scope"
                  :color="scopeColor(scope)"
                  :variant="scopeVariant(scope)"
                />
              </div>
            </td>
            <td class="px-4 py-2.5 text-[var(--ui-text)] break-all">{{ token.created_by ?? '—' }}</td>
            <td class="px-4 py-2.5 whitespace-nowrap text-[var(--ui-text-toned)]"><RelativeTime :at="token.created_at" /></td>
            <td class="px-4 py-2.5 whitespace-nowrap text-[var(--ui-text-toned)]">
              <RelativeTime v-if="token.last_used_at" :at="token.last_used_at" />
              <span v-else class="text-[var(--ui-text-dimmed)]">Never</span>
            </td>
            <td class="px-4 py-2.5 whitespace-nowrap text-[var(--ui-text-toned)]">
              <RelativeTime v-if="token.expires_at" :at="token.expires_at" />
              <span v-else class="text-[var(--ui-text-dimmed)]">Never</span>
            </td>
            <td class="px-4 py-2.5 text-right">
              <UButton
                label="Revoke"
                color="error"
                variant="outline"
                size="sm"
                :aria-label="`Revoke ${token.name}`"
                @click="askRevoke(token)"
              />
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <UModal
      :open="creating"
      :title="createTitle"
      :dismissible="!pending"
      @update:open="(value: boolean) => { if (!value && !pending) closeCreate() }"
    >
      <template #body>
        <div v-if="created" class="flex flex-col gap-4">
          <p class="text-sm text-[var(--ui-text)]">Copy the token and store it where your tools can read it.</p>
          <div class="flex items-center gap-2">
            <code class="min-w-0 flex-1 break-all rounded-md border border-[var(--gallery-border-strong)] bg-[var(--gallery-chrome)] px-3 py-2 font-mono text-sm text-[var(--ui-text-highlighted)]">{{ created.token }}</code>
            <UButton label="Copy" icon="i-lucide-copy" variant="outline" color="neutral" @click="copyToken" />
          </div>
          <p class="flex items-center gap-2 text-sm font-medium text-[var(--ui-text-highlighted)]">
            <UIcon name="i-lucide-info" class="size-4 shrink-0" aria-hidden="true" />
            <span>This token won't be shown again.</span>
          </p>
        </div>

        <form v-else id="create-token" class="flex flex-col gap-5" novalidate @submit.prevent="create">
          <UFormField label="Name" name="name" :error="nameError || undefined" required>
            <UInput v-model="name" name="name" class="w-full" autocomplete="off" />
          </UFormField>

          <label class="flex flex-col gap-1.5">
            <span class="text-sm font-medium text-[var(--color-gallery-100)]">Scopes</span>
            <select
              v-model="scopes"
              name="scopes"
              multiple
              size="3"
              class="rounded-md border border-[var(--gallery-border-strong)] bg-[var(--gallery-wall)] px-3 py-2 text-sm text-[var(--ui-text-highlighted)] focus:border-[var(--ui-warning)] focus:outline-none"
            >
              <option v-for="scope in availableScopes" :key="scope" :value="scope">{{ scope }}</option>
            </select>
            <span class="text-xs text-[var(--ui-text-muted)]">Hold Ctrl or Cmd to choose more than one.</span>
            <span v-if="scopeError" class="text-sm text-[var(--ui-error)]">{{ scopeError }}</span>
          </label>

          <UFormField
            label="Expires on"
            name="expires"
            hint="Optional. The token stops working at the end of this day, UTC."
            :error="expiryError || undefined"
          >
            <UInput v-model="expiresOn" name="expires" type="date" class="w-full" />
          </UFormField>
        </form>
      </template>

      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <template v-if="created">
            <UButton label="Done" @click="closeCreate" />
          </template>
          <template v-else>
            <UButton label="Cancel" variant="ghost" color="neutral" :disabled="pending" @click="closeCreate" />
            <UButton label="Create token" :loading="pending" @click="create" />
          </template>
        </div>
      </template>
    </UModal>

    <ConfirmTyped
      v-model:open="revokeOpen"
      title="Revoke token?"
      :message="`Revoke ${revokeName}. Anything that uses it will stop working.`"
      :expected="revokeName"
      confirm-label="Revoke token"
      :loading="revoking"
      @confirm="revoke"
    />
  </div>
</template>
