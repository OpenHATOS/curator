<script setup lang="ts">
import { useSortable } from '@vueuse/integrations/useSortable'
import type { Repo, RepoKind, SetMembers } from '~/types'

const props = defineProps<{ repo: Repo; allRepos: Repo[] }>()
const emit = defineEmits<{ saved: [repo: Repo] }>()

const api = useApi()
const toastError = useToastError()
const toast = useToast()
const { isOwner, load: loadMe } = useMe()

// Members see the order but cannot change it. Every control that writes is rendered for owners only.
onMounted(loadMe)

// `order` is the only copy the user edits. Drag, the move buttons and the
// add and remove controls all write to it.
const list = ref<HTMLOListElement | null>(null)
const order = ref<string[]>([...props.repo.members])
const saving = ref(false)

const repoPath = computed(() => `/api/v1/admin/repos/${encodeURIComponent(props.repo.name)}`)

// Drag is an addition. The move buttons do the same job for keyboard and touch users.
useSortable(list, order, { handle: '[data-handle]', animation: 150 })

// When the server's member list changes, the local copy follows it.
watch(
  () => props.repo.members.join('\n'),
  () => {
    order.value = [...props.repo.members]
  },
)

function sameOrder(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((name, index) => name === b[index])
}

const dirty = computed(() => !sameOrder(order.value, props.repo.members))

function kindOf(name: string): RepoKind | undefined {
  return props.allRepos.find((repo) => repo.name === name)?.kind
}

const candidates = computed(() =>
  props.allRepos
    .filter((repo) => repo.kind !== 'virtual' && !order.value.includes(repo.name))
    .map((repo) => repo.name),
)

/** One pair per remote ranked above a local member. */
const remoteAboveLocal = computed<[remote: string, local: string][]>(() => {
  const pairs: [string, string][] = []
  order.value.forEach((member, index) => {
    if (kindOf(member) !== 'remote') return
    for (const below of order.value.slice(index + 1)) {
      if (kindOf(below) === 'local') pairs.push([member, below])
    }
  })
  return pairs
})

function move(name: string, direction: -1 | 1) {
  const from = order.value.indexOf(name)
  const to = from + direction
  if (from < 0 || to < 0 || to >= order.value.length) return
  const next = [...order.value]
  next.splice(to, 0, ...next.splice(from, 1))
  order.value = next
  void refocus(name, direction)
}

/** Keeps keyboard focus on the moved row, since moving the DOM can drop it. */
async function refocus(name: string, direction: -1 | 1) {
  await nextTick()
  const row = Array.from(list.value?.querySelectorAll<HTMLElement>('li[data-member]') ?? []).find(
    (item) => item.dataset.member === name,
  )
  const wanted = row?.querySelector<HTMLButtonElement>(`[data-move="${direction < 0 ? 'up' : 'down'}"]`)
  const fallback = row?.querySelector<HTMLButtonElement>(`[data-move="${direction < 0 ? 'down' : 'up'}"]`)
  const target = wanted?.disabled ? fallback : wanted
  target?.focus()
}

function remove(name: string) {
  order.value = order.value.filter((member) => member !== name)
}

function addMember(event: Event) {
  const select = event.target as HTMLSelectElement
  const name = select.value
  select.value = ''
  if (name) order.value = [...order.value, name]
}

function reset() {
  order.value = [...props.repo.members]
}

async function save() {
  saving.value = true
  try {
    const body: SetMembers = { members: [...order.value] }
    await api.put(`${repoPath.value}/members`, body)
    // Another tab may have changed the order too, so show what the server kept.
    const fresh = await api.get<Repo>(repoPath.value)
    order.value = [...fresh.members]
    emit('saved', fresh)
    toast.add({ title: 'Saved', color: 'success' })
  } catch (err) {
    toastError(err)
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <div class="flex flex-col gap-4">
    <div
      v-for="[remote, local] in remoteAboveLocal"
      :key="`${remote}|${local}`"
      role="alert"
      class="flex items-start gap-3 rounded-[2px] border border-[var(--ui-warning)]/40 bg-[var(--gallery-elevated)] px-4 py-3 text-sm text-[var(--label-bg)]"
    >
      <UIcon
        name="i-lucide-triangle-alert"
        class="mt-0.5 size-4 shrink-0 text-[var(--ui-warning)]"
        aria-hidden="true"
      />
      <span>
        Remote "{{ remote }}" ranks above local "{{ local }}". If someone publishes one of your private crate names to "{{ remote }}", that name will be served from "{{ remote }}".
      </span>
    </div>

    <ol ref="list" class="flex flex-col gap-2" aria-label="Members in precedence order">
      <li
        v-for="(member, index) in order"
        :key="member"
        :data-member="member"
        class="flex items-center gap-3 rounded-[2px] bg-[var(--label-bg)] px-3 py-2.5 text-[var(--label-ink)]"
      >
        <UIcon
          v-if="isOwner"
          data-handle
          name="i-lucide-grip-vertical"
          class="size-4 shrink-0 cursor-grab text-[var(--label-subtle)]"
          aria-hidden="true"
        />
        <span class="w-5 shrink-0 text-xs font-semibold text-[var(--label-subtle)] tabular-nums">{{ index + 1 }}.</span>
        <div class="min-w-0 flex-1">
          <div class="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
            <span class="text-sm font-bold text-[var(--label-ink)] break-all">{{ member }}</span>
            <span v-if="kindOf(member)" class="text-xs text-[var(--label-muted)]">{{ kindOf(member) }}</span>
          </div>
          <div
            class="mt-0.5 text-xs"
            :class="kindOf(member) === 'local' ? 'font-semibold text-[var(--label-patina)]' : 'text-[var(--label-subtle)]'"
          >
            {{ findCrateCreditLine(member, allRepos) }}
          </div>
        </div>
        <div v-if="isOwner" class="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            data-move="up"
            :aria-label="`Move ${member} up`"
            :disabled="index === 0"
            class="inline-flex size-7 items-center justify-center rounded-sm text-[var(--label-muted)] transition-colors duration-150 hover:bg-[var(--label-control-hover)] hover:text-[var(--label-ink)] disabled:pointer-events-none disabled:opacity-30"
            @click="move(member, -1)"
          >
            <UIcon name="i-lucide-arrow-up" class="size-4" aria-hidden="true" />
          </button>
          <button
            type="button"
            data-move="down"
            :aria-label="`Move ${member} down`"
            :disabled="index === order.length - 1"
            class="inline-flex size-7 items-center justify-center rounded-sm text-[var(--label-muted)] transition-colors duration-150 hover:bg-[var(--label-control-hover)] hover:text-[var(--label-ink)] disabled:pointer-events-none disabled:opacity-30"
            @click="move(member, 1)"
          >
            <UIcon name="i-lucide-arrow-down" class="size-4" aria-hidden="true" />
          </button>
          <button
            type="button"
            :aria-label="`Remove ${member}`"
            class="inline-flex size-7 items-center justify-center rounded-sm text-[var(--label-muted)] transition-colors duration-150 hover:bg-[var(--color-refusal-100)] hover:text-[var(--label-red)]"
            @click="remove(member)"
          >
            <UIcon name="i-lucide-x" class="size-4" aria-hidden="true" />
          </button>
        </div>
      </li>
    </ol>
    <p v-if="order.length === 0" class="text-sm text-[var(--ui-text-muted)]">
      {{ isOwner ? 'No members yet. Add one below.' : 'No members yet.' }}
    </p>

    <template v-if="isOwner">
      <label class="flex max-w-xs flex-col gap-1.5">
        <span class="text-xs font-medium text-[var(--ui-text-toned)]">Add member</span>
        <SelectWrap>
          <select
            name="add_member"
            class="gallery-select bg-[var(--gallery-panel)]"
            :disabled="candidates.length === 0"
            @change="addMember"
          >
            <option value="">
              {{ candidates.length > 0 ? 'Choose a repository' : 'No repositories left to add' }}
            </option>
            <option v-for="name in candidates" :key="name" :value="name">{{ name }}</option>
          </select>
        </SelectWrap>
      </label>

      <div class="flex flex-wrap gap-2">
        <UButton label="Save" :disabled="!dirty || saving" :loading="saving" @click="save" />
        <UButton
          label="Reset"
          variant="outline"
          color="neutral"
          :disabled="!dirty || saving"
          @click="reset"
        />
      </div>
    </template>
  </div>
</template>
