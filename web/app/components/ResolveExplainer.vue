<script setup lang="ts">
import type { MemberResolution, Repo, ResolveResult } from '~/types'

const props = defineProps<{ virtualRepo: string }>()

const api = useApi()
const toastError = useToastError()

const crateName = ref('')
const pending = ref(false)
const result = ref<ResolveResult | null>(null)
// The virtual repo's members in order. A member missing from the result was not checked.
const memberNames = ref<string[]>([])

interface Row {
  member: string
  state: string
}

const rows = computed<Row[]>(() => {
  if (!result.value) return []
  const answers = new Map<string, MemberResolution>(
    result.value.members.map((answer) => [answer.member, answer]),
  )
  const ordered: Row[] = memberNames.value.map(
    (member) => answers.get(member) ?? { member, state: 'not_checked' },
  )
  for (const answer of result.value.members) {
    if (!memberNames.value.includes(answer.member)) ordered.push(answer)
  }
  return ordered
})

const headline = computed(() => {
  const found = result.value
  if (!found) return ''
  if (found.fail_closed) {
    const blocker = rows.value.find((row) => row.state === 'unavailable')
    return `${found.crate_name}: Fails closed at ${blocker?.member ?? 'a member'}`
  }
  if (found.owner) return `${found.crate_name}: Served from ${found.owner}`
  return `${found.crate_name}: Not found`
})

function stateLabel(state: string): string {
  return state === 'not_checked' ? 'not checked' : state
}

function stateColor(state: string): 'success' | 'error' | 'neutral' {
  if (state === 'owns') return 'success'
  if (state === 'unavailable') return 'error'
  return 'neutral'
}

async function explain() {
  const crate = crateName.value.trim()
  if (!crate) return
  // The previous answer describes a different lookup, so it goes before the new one is sent.
  result.value = null
  pending.value = true
  try {
    const [answer, repo] = await Promise.all([
      api.get<ResolveResult>(
        `/api/v1/admin/resolve/${encodeURIComponent(props.virtualRepo)}/${encodeURIComponent(crate)}`,
      ),
      api.get<Repo>(`/api/v1/admin/repos/${encodeURIComponent(props.virtualRepo)}`),
    ])
    result.value = answer
    memberNames.value = repo.members
  } catch (err) {
    toastError(err)
  } finally {
    pending.value = false
  }
}
</script>

<template>
  <section aria-labelledby="explain-heading" class="flex flex-col gap-4">
    <h2 id="explain-heading" class="font-semibold">Which member serves a crate?</h2>

    <form class="flex flex-wrap items-end gap-3" novalidate @submit.prevent="explain">
      <UFormField label="Crate name" name="crate" class="min-w-64">
        <UInput v-model="crateName" name="crate" class="w-full" autocomplete="off" spellcheck="false" />
      </UFormField>
      <UButton type="submit" label="Explain" :loading="pending" />
    </form>

    <template v-if="result">
      <p role="status" class="text-lg font-semibold">{{ headline }}</p>
      <ol class="flex flex-col gap-2">
        <li
          v-for="row in rows"
          :key="row.member"
          :data-member="row.member"
          class="flex items-center gap-3 rounded-md border border-default px-3 py-2"
        >
          <span class="min-w-0 flex-1 break-all">{{ row.member }}</span>
          <UBadge
            :label="stateLabel(row.state)"
            :color="stateColor(row.state)"
            variant="subtle"
          />
        </li>
      </ol>
      <UAlert
        v-if="result.multiple_members_have_name"
        color="warning"
        variant="subtle"
        title="More than one member has this crate name. The member higher in the order is served."
      />
    </template>
  </section>
</template>
