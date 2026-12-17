<script setup lang="ts">
import type { CreateRepo, Repo, RepoKind, RemoteSettings, UpdateRepo } from '~/types'

const props = defineProps<{
  mode: 'create' | 'edit'
  initial?: Repo
  pending?: boolean
}>()

const emit = defineEmits<{
  submit: [payload: CreateRepo | UpdateRepo]
}>()

const NAME_PATTERN = /^[a-z0-9][a-z0-9-]{0,62}$/
const WHOLE_SECONDS = /^\d+$/

const kinds: { label: string; value: RepoKind; hint: string }[] = [
  {
    label: 'Remote',
    value: 'remote',
    hint: 'Caches crates from an upstream registry.',
  },
  {
    label: 'Local',
    value: 'local',
    hint: 'Holds crates published to curator. Has no extra settings.',
  },
  {
    label: 'Virtual',
    value: 'virtual',
    hint: 'Serves an ordered list of other repos. Members are set on the repository page after creation.',
  },
]

const name = ref(props.initial?.name ?? '')
const kind = ref<RepoKind>(props.initial?.kind ?? 'remote')
const upstreamUrl = ref(props.initial?.remote?.upstream_index_url ?? 'https://index.crates.io/')
const metadataTtl = ref(String(props.initial?.remote?.metadata_ttl_secs ?? 600))
const negativeTtl = ref(String(props.initial?.remote?.negative_ttl_secs ?? 300))
const mirrorYanks = ref(props.initial?.remote?.mirror_upstream_yanks ?? true)

const errors = reactive<Record<'name' | 'upstream' | 'metadataTtl' | 'negativeTtl', string>>({
  name: '',
  upstream: '',
  metadataTtl: '',
  negativeTtl: '',
})

const isEdit = computed(() => props.mode === 'edit')
const hint = computed(() => kinds.find((option) => option.value === kind.value)?.hint ?? '')

function isHttpUrl(text: string): boolean {
  try {
    const url = new URL(text)
    return url.protocol === 'https:' || url.protocol === 'http:'
  } catch {
    return false
  }
}

function validate(): boolean {
  errors.name =
    !isEdit.value && !NAME_PATTERN.test(name.value)
      ? 'Use 1 to 63 lowercase letters, digits or hyphens. Start with a letter or digit.'
      : ''

  const remote = kind.value === 'remote'
  errors.upstream = remote && !isHttpUrl(upstreamUrl.value) ? 'Enter an http or https URL.' : ''
  const ttlError = 'Enter a whole number of seconds, 0 or more.'
  errors.metadataTtl = remote && !WHOLE_SECONDS.test(metadataTtl.value) ? ttlError : ''
  errors.negativeTtl = remote && !WHOLE_SECONDS.test(negativeTtl.value) ? ttlError : ''

  return !Object.values(errors).some((message) => message !== '')
}

function remoteSettings(): RemoteSettings {
  return {
    upstream_index_url: upstreamUrl.value,
    metadata_ttl_secs: Number(metadataTtl.value),
    negative_ttl_secs: Number(negativeTtl.value),
    mirror_upstream_yanks: mirrorYanks.value,
  }
}

function submit() {
  if (!validate()) return

  if (isEdit.value) {
    const update: UpdateRepo = kind.value === 'remote' ? { remote: remoteSettings() } : {}
    emit('submit', update)
    return
  }

  const create: CreateRepo = { name: name.value, kind: kind.value }
  if (kind.value === 'remote') create.remote = remoteSettings()
  emit('submit', create)
}
</script>

<template>
  <form class="flex flex-col gap-5" novalidate @submit.prevent="submit">
    <UFormField label="Name" name="name" :error="errors.name || undefined" required>
      <UInput
        v-model="name"
        name="name"
        class="w-full"
        :disabled="isEdit"
        autocomplete="off"
        spellcheck="false"
      />
    </UFormField>

    <label class="flex flex-col gap-1.5">
      <span class="text-sm font-medium text-[#e8ecf0]">Kind</span>
      <select
        v-model="kind"
        name="kind"
        class="h-9 rounded-md border border-[#2c3b4f] bg-[#17212e] px-3 text-sm text-[#f1f4f7] focus:border-[#d9a441] focus:outline-none disabled:opacity-60"
        :disabled="isEdit"
      >
        <option v-for="option in kinds" :key="option.value" :value="option.value">
          {{ option.label }}
        </option>
      </select>
      <span class="text-xs text-[#8c9aa9]">{{ hint }}</span>
    </label>

    <template v-if="kind === 'remote'">
      <UFormField
        label="Upstream index URL"
        name="upstream_index_url"
        :error="errors.upstream || undefined"
        required
      >
        <UInput
          v-model="upstreamUrl"
          name="upstream_index_url"
          type="url"
          class="w-full"
          autocomplete="off"
        />
      </UFormField>

      <div class="grid gap-4 sm:grid-cols-2">
        <UFormField
          label="Metadata TTL (seconds)"
          name="metadata_ttl_secs"
          :error="errors.metadataTtl || undefined"
          required
        >
          <UInput v-model="metadataTtl" name="metadata_ttl_secs" inputmode="numeric" class="w-full tabular-nums" />
        </UFormField>
        <UFormField
          label="Negative TTL (seconds)"
          name="negative_ttl_secs"
          :error="errors.negativeTtl || undefined"
          required
        >
          <UInput v-model="negativeTtl" name="negative_ttl_secs" inputmode="numeric" class="w-full tabular-nums" />
        </UFormField>
      </div>

      <UCheckbox
        v-model="mirrorYanks"
        name="mirror_upstream_yanks"
        label="Mirror upstream yanks"
        description="Yanks made upstream are applied to cached versions."
      />
    </template>

    <div>
      <UButton
        type="submit"
        :label="isEdit ? 'Save changes' : 'Create repository'"
        :loading="pending"
      />
    </div>
  </form>
</template>
