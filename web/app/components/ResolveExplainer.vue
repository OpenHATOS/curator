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

const decisionReason = computed(() => {
  const found = result.value
  if (!found) return ''
  if (found.fail_closed) {
    return 'Resolution stopped because an upstream source was unavailable. Curator refuses rather than guessing from a lower-precedence source.'
  }
  if (found.owner) {
    return `${found.owner} is the highest source in hanging order that holds ${found.crate_name}.`
  }
  return 'Every source in hanging order was checked and none holds this crate name.'
})

function stateLabel(state: string): string {
  return state === 'not_checked' ? 'not checked' : state
}

function stateWhy(state: string): string {
  if (state === 'owns') return 'Owns this name — resolution stops here'
  if (state === 'absent') return 'Does not hold this name — passed to next source'
  if (state === 'unavailable') return 'Source unreachable — resolution fails closed'
  return 'Skipped because an earlier source already decided'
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
  <section aria-labelledby="explain-heading" class="flex flex-col gap-4 rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] p-5">
    <h2 id="explain-heading">Which member serves a crate?</h2>

    <form class="flex flex-wrap items-end gap-3" novalidate @submit.prevent="explain">
      <UFormField label="Crate name" name="crate" class="min-w-64 flex-1 sm:flex-initial">
        <UInput v-model="crateName" name="crate" placeholder="e.g. serde" class="w-full" autocomplete="off" spellcheck="false" />
      </UFormField>
      <UButton type="submit" label="Explain" :loading="pending" />
    </form>

    <template v-if="result">
      <!-- Decision 1: which collection holds the name -->
      <div
        class="rounded-[2px] border px-4 py-3"
        :class="
          result.fail_closed
            ? 'border-[var(--ui-error)]/40 bg-[var(--gallery-elevated)]'
            : result.owner
              ? 'border-[var(--ui-success)]/40 bg-[var(--gallery-elevated)]'
              : 'border-[var(--gallery-border-strong)] bg-[var(--gallery-wall)]'
        "
      >
        <p role="status" class="text-base font-semibold text-[var(--ui-text-highlighted)]">{{ headline }}</p>
        <p class="mt-1 text-sm text-[var(--ui-text)]">{{ decisionReason }}</p>
      </div>

      <!-- Decision 2: why, in hanging order -->
      <div class="flex flex-col gap-2">
        <h3 class="text-xs font-medium tracking-[0.04em] text-[var(--ui-text-muted)] uppercase">Check order</h3>
        <ol class="flex flex-col gap-2">
          <li
            v-for="(row, index) in rows"
            :key="row.member"
            :data-member="row.member"
            class="flex items-center justify-between gap-3 rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-wall)] px-3.5 py-2.5"
          >
            <div class="min-w-0 flex-1">
              <div class="flex items-baseline gap-2">
                <span class="text-xs text-[var(--ui-text-muted)] tabular-nums">{{ index + 1 }}.</span>
                <span class="font-medium text-[var(--ui-text-highlighted)] break-all">{{ row.member }}</span>
              </div>
              <p class="mt-0.5 text-xs text-[var(--ui-text-muted)]">{{ stateWhy(row.state) }}</p>
            </div>
            <UBadge
              :label="stateLabel(row.state)"
              :color="stateColor(row.state)"
              variant="subtle"
            />
          </li>
        </ol>
      </div>

      <StatusNotice v-if="result.multiple_members_have_name" tone="neutral">
        <span>More than one member has this crate name. The member higher in the order is served.</span>
      </StatusNotice>
    </template>
  </section>
</template>
