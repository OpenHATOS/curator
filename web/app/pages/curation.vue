<script setup lang="ts">
import type {
  BlockedVersionView,
  CreateWaiver,
  PageBlockedVersionView,
  RuleView,
  SyncOutcomeView,
  SyncStatusView,
  UpdateRule,
  WaiverView,
} from '~/types'

const api = useApi()
const toastError = useToastError()
const toast = useToast()
const { isOwner, load: loadMe } = useMe()
// Members read every section and change none of them. The server enforces this too.
const canEdit = computed(() => isOwner.value)

const BLOCKED_PER_PAGE = 20
const WHOLE_NUMBER = /^\d+$/

const RULE_COPY: Record<string, { title: string; help: string }> = {
  immature: {
    title: 'Immature',
    help: 'Refuses a version published more recently than the minimum age. The first cached release that fixes a cached vulnerability advisory is not refused.',
  },
  single_version: {
    title: 'Single version',
    help: 'Refuses a crate that has only one published version, counting yanked ones.',
  },
  stale: {
    title: 'Stale',
    help: 'Refuses the newest stable version of a crate when it was published longer ago than the maximum age.',
  },
  unmaintained: {
    title: 'Unmaintained',
    help: 'Refuses a version that a RustSec unmaintained advisory affects.',
  },
  vulnerable: {
    title: 'Vulnerable',
    help: 'Refuses a version that a RustSec vulnerability advisory affects.',
  },
}

function titleOf(name: string): string {
  return RULE_COPY[name]?.title ?? name
}

function todayUtc(): string {
  return new Date().toISOString().slice(0, 10)
}

// ---- Rules ---------------------------------------------------------------

/** Parameters as the server stores them. Missing keys fall back to the spec defaults. */
interface StoredParams {
  include_unsound?: boolean
  max_age_months?: number
  min_age_days?: number
  relax_cve?: boolean
  relax_min_cvss?: number | null
}

/** One rule as it is being edited. Numbers stay text until saved, so a half-typed value is kept. */
interface RuleDraft {
  enabled: boolean
  mode: 'enforce' | 'dry_run'
  includeUnsound: boolean
  maxAgeMonths: string
  minAgeDays: string
  relaxCve: boolean
  relaxMinCvss: string
  error: string
}

const rules = ref<RuleView[]>([])
const drafts = reactive<Record<string, RuleDraft>>({})
const rulesLoading = ref(true)
const rulesFailed = ref(false)
const savingRule = reactive<Record<string, boolean>>({})

function draftFor(view: RuleView): RuleDraft {
  const params = view.params as StoredParams
  return {
    enabled: view.enabled,
    mode: view.mode === 'dry_run' ? 'dry_run' : 'enforce',
    includeUnsound: params.include_unsound ?? false,
    maxAgeMonths: String(params.max_age_months ?? 18),
    minAgeDays: String(params.min_age_days ?? 2),
    relaxCve: params.relax_cve ?? true,
    relaxMinCvss: params.relax_min_cvss == null ? '' : String(params.relax_min_cvss),
    error: '',
  }
}

/** The parameters a rule takes, read from its draft, or the message for the first value out of range. */
function paramsFor(name: string, draft: RuleDraft): { params: Record<string, unknown> } | { error: string } {
  if (name === 'vulnerable') {
    return { params: { include_unsound: draft.includeUnsound } }
  }
  if (name === 'stale') {
    const months = draft.maxAgeMonths.trim()
    if (!WHOLE_NUMBER.test(months)) return { error: 'Enter a whole number of months, zero or more.' }
    return { params: { max_age_months: Number(months) } }
  }
  if (name === 'immature') {
    const days = draft.minAgeDays.trim()
    if (!WHOLE_NUMBER.test(days)) return { error: 'Enter a whole number of days, zero or more.' }
    const cvss = draft.relaxMinCvss.trim()
    const score = cvss === '' ? null : Number(cvss)
    if (score !== null && !(Number.isFinite(score) && score >= 0 && score <= 10)) {
      return { error: 'Enter a CVSS score from 0 to 10, or leave it blank to accept any score.' }
    }
    return { params: { min_age_days: Number(days), relax_cve: draft.relaxCve, relax_min_cvss: score } }
  }
  return { params: {} }
}

function applyRules(list: RuleView[]) {
  rules.value = list
  for (const view of list) drafts[view.rule] = draftFor(view)
}

async function loadRules() {
  rulesFailed.value = false
  try {
    applyRules(await api.get<RuleView[]>('/api/v1/admin/curation/rules'))
  } catch (err) {
    rulesFailed.value = true
    toastError(err)
  } finally {
    rulesLoading.value = false
  }
}

async function saveRule(view: RuleView) {
  const draft = drafts[view.rule]!
  const result = paramsFor(view.rule, draft)
  if ('error' in result) {
    draft.error = result.error
    return
  }
  draft.error = ''
  savingRule[view.rule] = true
  const body: UpdateRule = {
    enabled: draft.enabled,
    mode: draft.mode,
    params: result.params as UpdateRule['params'],
  }
  try {
    const saved = await api.put<RuleView>(
      `/api/v1/admin/curation/rules/${encodeURIComponent(view.rule)}`,
      body,
    )
    rules.value = rules.value.map((item) => (item.rule === saved.rule ? saved : item))
    drafts[saved.rule] = draftFor(saved)
    toast.add({ title: `${titleOf(view.rule)} rule saved`, color: 'success' })
  } catch (err) {
    toastError(err)
  } finally {
    savingRule[view.rule] = false
  }
}

// ---- Waivers -------------------------------------------------------------

const waivers = ref<WaiverView[]>([])
const waiversLoading = ref(true)
const waiversFailed = ref(false)

async function loadWaivers() {
  waiversFailed.value = false
  try {
    waivers.value = await api.get<WaiverView[]>('/api/v1/admin/curation/waivers')
  } catch (err) {
    waiversFailed.value = true
    toastError(err)
  } finally {
    waiversLoading.value = false
  }
}

const revokeOpen = ref(false)
const revokeTarget = ref<WaiverView | null>(null)
const revoking = ref(false)
const revokeName = computed(() => revokeTarget.value?.crate_name ?? '')

function askRevoke(item: WaiverView) {
  revokeTarget.value = item
  revokeOpen.value = true
}

async function revokeWaiver() {
  const target = revokeTarget.value
  if (!target) return
  revoking.value = true
  try {
    await api.del(`/api/v1/admin/curation/waivers/${target.id}`)
    toast.add({ title: 'Waiver revoked', color: 'success' })
    revokeOpen.value = false
    await Promise.all([loadWaivers(), loadBlocked()])
  } catch (err) {
    toastError(err)
    revokeOpen.value = false
  } finally {
    revoking.value = false
  }
}

/** The form for a new waiver. Its fields are cleared each time the modal opens. */
const creating = ref(false)
const pending = ref(false)
const waiverDraft = reactive({
  repo: '',
  crateName: '',
  versionReq: '',
  rule: '',
  reason: '',
  expiresOn: '',
})
const waiverErrors = reactive({ repo: '', crateName: '', reason: '', expiresOn: '' })

/** Opens the waiver form. A blocked row passes its repo, crate, version and rule, so the form starts on that exemption. */
function openWaiver(prefill?: { repo: string; crateName: string; version?: string; rule?: string }) {
  Object.assign(waiverDraft, {
    repo: prefill?.repo ?? '',
    crateName: prefill?.crateName ?? '',
    versionReq: prefill?.version ? `=${prefill.version}` : '',
    rule: prefill?.rule ?? '',
    reason: '',
    expiresOn: '',
  })
  Object.assign(waiverErrors, { repo: '', crateName: '', reason: '', expiresOn: '' })
  creating.value = true
}

async function createWaiver() {
  waiverErrors.repo = waiverDraft.repo.trim() === '' ? 'Enter the repo that caches the crate, such as crates-io.' : ''
  waiverErrors.crateName = waiverDraft.crateName.trim() === '' ? 'Enter the crate name.' : ''
  waiverErrors.reason = waiverDraft.reason.trim() === '' ? 'Say why the exemption is granted.' : ''
  waiverErrors.expiresOn =
    waiverDraft.expiresOn !== '' && waiverDraft.expiresOn <= todayUtc() ? 'Choose a date after today.' : ''
  if (waiverErrors.repo || waiverErrors.crateName || waiverErrors.reason || waiverErrors.expiresOn) return

  const body: CreateWaiver = {
    repo: waiverDraft.repo.trim(),
    crate: waiverDraft.crateName.trim(),
    reason: waiverDraft.reason.trim(),
  }
  const versionReq = waiverDraft.versionReq.trim()
  if (versionReq !== '') body.version_req = versionReq
  if (waiverDraft.rule !== '') body.rule = waiverDraft.rule
  if (waiverDraft.expiresOn !== '') body.expires_at = `${waiverDraft.expiresOn}T23:59:59Z`

  pending.value = true
  try {
    await api.post<WaiverView>('/api/v1/admin/curation/waivers', body)
    toast.add({ title: 'Waiver created', color: 'success' })
    creating.value = false
    await Promise.all([loadWaivers(), loadBlocked()])
  } catch (err) {
    toastError(err)
  } finally {
    pending.value = false
  }
}

// ---- Blocked versions ----------------------------------------------------

const blocked = ref<PageBlockedVersionView | null>(null)
const blockedPage = ref(1)
const blockedLoading = ref(true)
const blockedFailed = ref(false)
const blockedPageCount = computed(() =>
  Math.max(1, Math.ceil((blocked.value?.total ?? 0) / BLOCKED_PER_PAGE)),
)

async function loadBlocked() {
  blockedFailed.value = false
  try {
    blocked.value = await api.get<PageBlockedVersionView>(
      `/api/v1/admin/curation/blocked?page=${blockedPage.value}&per_page=${BLOCKED_PER_PAGE}`,
    )
  } catch (err) {
    blockedFailed.value = true
    toastError(err)
  } finally {
    blockedLoading.value = false
  }
}

function goBlocked(delta: number) {
  blockedPage.value += delta
  blockedLoading.value = true
  loadBlocked()
}

function waiverForBlocked(item: BlockedVersionView, rule: string) {
  openWaiver({ repo: item.repo, crateName: item.crate_name, version: item.version, rule })
}

// ---- Advisory sync -------------------------------------------------------

const sync = ref<SyncStatusView | null>(null)
const syncFailed = ref(false)
const syncing = ref(false)

async function loadStatus() {
  syncFailed.value = false
  try {
    sync.value = await api.get<SyncStatusView>('/api/v1/admin/curation/advisories/status')
  } catch (err) {
    syncFailed.value = true
    toastError(err)
  }
}

async function syncNow() {
  syncing.value = true
  try {
    const outcome = await api.post<SyncOutcomeView>('/api/v1/admin/curation/advisories/sync', {})
    toast.add({
      title: outcome.changed ? 'Advisories updated' : 'Advisories already current',
      color: 'success',
    })
    await loadStatus()
  } catch (err) {
    toastError(err)
  } finally {
    syncing.value = false
  }
}

const revokeMessage = computed(() => {
  const target = revokeTarget.value
  if (!target) return ''
  const scope = target.rule ? `${target.rule} waiver` : 'Waiver'
  return `${scope} for ${target.crate_name} stops applying at once. Versions it lifted can be refused again on their next request.`
})

onMounted(() => {
  loadMe()
  loadRules()
  loadWaivers()
  loadBlocked()
  loadStatus()
})
</script>

<template>
  <div class="flex w-full min-w-0 max-w-6xl flex-col gap-8">
    <div>
      <h1>Curation</h1>
      <p class="mt-1 text-sm text-[var(--ui-text-muted)]">
        Policies that refuse crate versions from remote repos, and the waivers that lift them.
      </p>
    </div>

    <section aria-labelledby="rules-heading" class="flex flex-col gap-3">
      <h2 id="rules-heading">Rules</h2>
      <p class="text-sm text-[var(--ui-text-muted)]">
        A dry-run rule records its decision and shows it on the version, without refusing the download.
      </p>

      <p v-if="rulesLoading && rules.length === 0" class="text-sm text-[var(--ui-text-muted)]">Loading…</p>
      <p v-else-if="rulesFailed && rules.length === 0" class="text-sm text-[var(--ui-error)]">
        The rules could not be loaded.
      </p>
      <div v-else class="divide-y divide-[var(--gallery-border)] rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)]">
        <form
          v-for="view in rules"
          :key="view.rule"
          :aria-label="`${titleOf(view.rule)} rule`"
          class="flex flex-col gap-4 p-4"
          novalidate
          @submit.prevent="saveRule(view)"
        >
          <div class="flex flex-wrap items-start justify-between gap-3">
            <div class="min-w-0">
              <h3>
                {{ titleOf(view.rule) }}
                <span class="ml-1.5 font-mono text-xs font-normal text-[var(--ui-text-muted)]">{{ view.rule }}</span>
              </h3>
              <p class="mt-1 text-sm text-[var(--ui-text-muted)]">{{ RULE_COPY[view.rule]?.help }}</p>
            </div>
            <USwitch
              v-model="drafts[view.rule]!.enabled"
              :name="`${view.rule}_enabled`"
              label="Enabled"
              :disabled="!canEdit"
            />
          </div>

          <div class="flex flex-wrap items-end gap-4">
            <label class="flex min-w-44 flex-col gap-1.5">
              <span class="text-xs font-medium text-[var(--ui-text-toned)]">Mode</span>
              <SelectWrap>
                <select
                  v-model="drafts[view.rule]!.mode"
                  :name="`${view.rule}_mode`"
                  class="gallery-select"
                  :disabled="!canEdit"
                >
                  <option value="enforce">Enforce: refuse</option>
                  <option value="dry_run">Dry run: record only</option>
                </select>
              </SelectWrap>
            </label>

            <template v-if="view.rule === 'immature'">
              <UFormField label="Minimum age (days)" :name="`${view.rule}_min_age_days`">
                <UInput
                  v-model="drafts[view.rule]!.minAgeDays"
                  :name="`${view.rule}_min_age_days`"
                  inputmode="numeric"
                  autocomplete="off"
                  :disabled="!canEdit"
                />
              </UFormField>
              <UFormField
                label="Minimum CVSS for a fix lift"
                :name="`${view.rule}_relax_min_cvss`"
                help="Blank accepts any score."
              >
                <UInput
                  v-model="drafts[view.rule]!.relaxMinCvss"
                  :name="`${view.rule}_relax_min_cvss`"
                  inputmode="decimal"
                  placeholder="Any score"
                  autocomplete="off"
                  :disabled="!canEdit"
                />
              </UFormField>
              <USwitch
                v-model="drafts[view.rule]!.relaxCve"
                :name="`${view.rule}_relax_cve`"
                label="Lift the refusal when the version fixes a cached advisory"
                :disabled="!canEdit"
              />
            </template>

            <UFormField v-else-if="view.rule === 'stale'" label="Maximum age (months)" :name="`${view.rule}_max_age_months`">
              <UInput
                v-model="drafts[view.rule]!.maxAgeMonths"
                :name="`${view.rule}_max_age_months`"
                inputmode="numeric"
                autocomplete="off"
                :disabled="!canEdit"
              />
            </UFormField>

            <USwitch
              v-else-if="view.rule === 'vulnerable'"
              v-model="drafts[view.rule]!.includeUnsound"
              :name="`${view.rule}_include_unsound`"
              label="Include unsound advisories"
              :disabled="!canEdit"
            />
          </div>

          <p v-if="drafts[view.rule]?.error" role="alert" class="text-sm text-[var(--ui-error)]">
            {{ drafts[view.rule]?.error }}
          </p>

          <div v-if="canEdit">
            <UButton
              type="submit"
              label="Save rule"
              :aria-label="`Save ${view.rule} rule`"
              :loading="savingRule[view.rule]"
            />
          </div>
        </form>
      </div>
    </section>

    <section aria-labelledby="waivers-heading" class="flex flex-col gap-3">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <h2 id="waivers-heading">Waivers</h2>
        <UButton v-if="canEdit" label="New waiver" icon="i-lucide-plus" variant="outline" color="neutral" @click="openWaiver()" />
      </div>
      <p class="text-sm text-[var(--ui-text-muted)]">
        A waiver lets one crate, a range of its versions or one version through a rule. Revoking a waiver stops it at once. Expired waivers are left out.
      </p>

      <p v-if="waiversLoading && waivers.length === 0" class="text-sm text-[var(--ui-text-muted)]">Loading…</p>
      <p v-else-if="waiversFailed && waivers.length === 0" class="text-sm text-[var(--ui-error)]">
        The waivers could not be loaded.
      </p>
      <p v-else-if="waivers.length === 0" class="rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] px-4 py-4 text-sm text-[var(--ui-text-muted)]">
        No active waivers.
      </p>
      <div v-else class="relative w-full min-w-0 overflow-x-auto rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)]">
        <table class="w-full text-left text-sm">
          <caption class="sr-only">Active curation waivers</caption>
          <thead class="border-b border-[var(--gallery-border)] text-xs text-[var(--ui-text-muted)]">
            <tr>
              <th scope="col" class="px-4 py-2.5 font-medium">Crate</th>
              <th scope="col" class="px-4 py-2.5 font-medium">Rule</th>
              <th scope="col" class="px-4 py-2.5 font-medium">Versions</th>
              <th scope="col" class="px-4 py-2.5 font-medium">Reason</th>
              <th scope="col" class="px-4 py-2.5 font-medium">Created</th>
              <th scope="col" class="px-4 py-2.5 font-medium">Expires</th>
              <th scope="col" class="px-4 py-2.5 text-right font-medium"><span class="sr-only">Actions</span></th>
            </tr>
          </thead>
          <tbody class="divide-y divide-[var(--gallery-border)]">
            <tr v-for="item in waivers" :key="item.id" class="hover:bg-[var(--gallery-elevated)]/40">
              <td class="px-4 py-2.5">
                <div class="font-medium text-[var(--ui-text-highlighted)] break-all">{{ item.crate_name }}</div>
                <div class="text-xs text-[var(--ui-text-muted)]">{{ item.repo }}</div>
              </td>
              <td class="px-4 py-2.5 font-mono text-xs text-[var(--ui-text)]">{{ item.rule ?? 'all rules' }}</td>
              <td class="px-4 py-2.5 font-mono text-xs text-[var(--ui-text)]">{{ item.version_req ?? 'All versions' }}</td>
              <td class="px-4 py-2.5 text-[var(--ui-text)] break-words">{{ item.reason }}</td>
              <td class="px-4 py-2.5 whitespace-nowrap text-[var(--ui-text-toned)]">
                <RelativeTime :at="item.created_at" />
                <div class="text-xs text-[var(--ui-text-muted)]">by {{ item.created_by }}</div>
              </td>
              <td class="px-4 py-2.5 whitespace-nowrap text-[var(--ui-text-toned)]">
                <RelativeTime v-if="item.expires_at" :at="item.expires_at" />
                <span v-else class="text-[var(--ui-text-dimmed)]">Never</span>
              </td>
              <td class="px-4 py-2.5 text-right">
                <UButton
                  v-if="canEdit"
                  label="Revoke"
                  color="error"
                  variant="outline"
                  size="sm"
                  :aria-label="`Revoke waiver for ${item.crate_name}`"
                  @click="askRevoke(item)"
                />
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </section>

    <section aria-labelledby="blocked-heading" class="flex flex-col gap-3">
      <h2 id="blocked-heading">Blocked versions</h2>
      <p class="text-sm text-[var(--ui-text-muted)]">
        Cached versions that an enforcing rule refuses, most recent first. A waiver for a reason lets that version through.
      </p>

      <p v-if="blockedLoading && !blocked" class="text-sm text-[var(--ui-text-muted)]">Loading…</p>
      <p v-else-if="blockedFailed && !blocked" class="text-sm text-[var(--ui-error)]">
        The blocked versions could not be loaded.
      </p>
      <p v-else-if="blocked && blocked.items.length === 0" class="rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)] px-4 py-4 text-sm text-[var(--ui-text-muted)]">
        Nothing is blocked.
      </p>
      <template v-else-if="blocked">
        <div class="relative w-full min-w-0 overflow-x-auto rounded-md border border-[var(--gallery-border)] bg-[var(--gallery-panel)]">
          <table class="w-full text-left text-sm">
            <caption class="sr-only">Blocked crate versions</caption>
            <thead class="border-b border-[var(--gallery-border)] text-xs text-[var(--ui-text-muted)]">
              <tr>
                <th scope="col" class="px-4 py-2.5 font-medium">Repo</th>
                <th scope="col" class="px-4 py-2.5 font-medium">Crate</th>
                <th scope="col" class="px-4 py-2.5 font-medium">Version</th>
                <th scope="col" class="px-4 py-2.5 font-medium">Blocked by</th>
                <th scope="col" class="px-4 py-2.5 font-medium">Blocked</th>
                <th scope="col" class="px-4 py-2.5 text-right font-medium"><span class="sr-only">Actions</span></th>
              </tr>
            </thead>
            <tbody class="divide-y divide-[var(--gallery-border)]">
              <tr v-for="item in blocked.items" :key="`${item.repo}/${item.crate_name}/${item.version}`" class="hover:bg-[var(--gallery-elevated)]/40">
                <td class="px-4 py-2.5 text-[var(--ui-text)]">{{ item.repo }}</td>
                <td class="px-4 py-2.5 font-medium text-[var(--ui-text-highlighted)] break-all">{{ item.crate_name }}</td>
                <td class="px-4 py-2.5 font-mono text-xs text-[var(--ui-text)]">{{ item.version }}</td>
                <td class="px-4 py-2.5">
                  <div class="flex flex-wrap gap-1">
                    <UBadge v-for="name in item.rules" :key="name" :label="name" color="error" variant="subtle" />
                  </div>
                </td>
                <td class="px-4 py-2.5 whitespace-nowrap text-[var(--ui-text-toned)]"><RelativeTime :at="item.blocked_at" /></td>
                <td class="px-4 py-2.5 text-right">
                  <div v-if="canEdit" class="flex flex-wrap justify-end gap-1.5">
                    <UButton
                      v-for="name in item.rules"
                      :key="name"
                      label="Create waiver"
                      size="sm"
                      variant="outline"
                      color="neutral"
                      :aria-label="`Create waiver for ${item.crate_name} ${item.version}, rule ${name}`"
                      @click="waiverForBlocked(item, name)"
                    />
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>

        <nav aria-label="Blocked pages" class="flex flex-wrap items-center justify-between gap-4 text-sm">
          <UButton
            label="Previous"
            variant="outline"
            color="neutral"
            :disabled="blockedPage <= 1 || blockedLoading"
            @click="goBlocked(-1)"
          />
          <p class="text-[var(--ui-text-muted)] tabular-nums" aria-live="polite">
            Page {{ blockedPage }} of {{ blockedPageCount }}
          </p>
          <UButton
            label="Next"
            variant="outline"
            color="neutral"
            :disabled="blockedPage >= blockedPageCount || blockedLoading"
            @click="goBlocked(1)"
          />
        </nav>
      </template>
    </section>

    <section aria-labelledby="sync-heading" class="flex flex-col gap-3 border-t border-[var(--gallery-border)] pt-6">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <h2 id="sync-heading">Advisory sync</h2>
        <UButton
          v-if="canEdit"
          label="Sync now"
          icon="i-lucide-refresh-cw"
          variant="outline"
          color="neutral"
          :loading="syncing"
          @click="syncNow"
        />
      </div>

      <p v-if="!sync && syncFailed" class="text-sm text-[var(--ui-error)]">The sync status could not be loaded.</p>
      <p v-else-if="!sync" class="text-sm text-[var(--ui-text-muted)]">Loading…</p>
      <StatusNotice v-else-if="sync.status === 'error'">
        <span>The last sync failed: {{ sync.error ?? 'unknown error' }}. The advisories stored before it still apply, so enforcement continues.</span>
      </StatusNotice>
      <p v-else-if="sync.status === 'never'" class="text-sm text-[var(--ui-text)]">
        No advisory data yet. Until the RustSec database is loaded, the vulnerable and unmaintained rules cannot refuse anything.
      </p>
      <p v-else class="text-sm text-[var(--ui-text)]">
        Advisory data synced <RelativeTime v-if="sync.synced_at" :at="sync.synced_at" />;
        <span class="tabular-nums">{{ sync.advisory_count }}</span> advisories stored.
      </p>
    </section>

    <UModal
      :open="creating"
      title="Create waiver"
      :dismissible="!pending"
      @update:open="(value: boolean) => { if (!value && !pending) creating = false }"
    >
      <template #body>
        <form id="create-waiver" class="flex flex-col gap-5" novalidate @submit.prevent="createWaiver">
          <UFormField
            label="Repo"
            name="repo"
            required
            hint="The remote repo that caches the crate. A virtual repo name also works."
            :error="waiverErrors.repo || undefined"
          >
            <UInput v-model="waiverDraft.repo" name="repo" class="w-full" autocomplete="off" spellcheck="false" />
          </UFormField>

          <UFormField label="Crate" name="crate" required :error="waiverErrors.crateName || undefined">
            <UInput v-model="waiverDraft.crateName" name="crate" class="w-full" autocomplete="off" spellcheck="false" />
          </UFormField>

          <UFormField
            label="Versions"
            name="version_req"
            hint="Optional. A semver requirement such as =1.2.3 or <2.0.0. Blank covers every version."
          >
            <UInput v-model="waiverDraft.versionReq" name="version_req" class="w-full" autocomplete="off" spellcheck="false" />
          </UFormField>

          <label class="flex flex-col gap-1.5">
            <span class="text-sm font-medium text-[var(--color-gallery-100)]">Rule</span>
            <SelectWrap>
              <select v-model="waiverDraft.rule" name="rule" class="gallery-select">
                <option value="">All rules</option>
                <option v-for="item in rules" :key="item.rule" :value="item.rule">{{ item.rule }}</option>
              </select>
            </SelectWrap>
          </label>

          <UFormField label="Reason" name="reason" required :error="waiverErrors.reason || undefined">
            <UInput v-model="waiverDraft.reason" name="reason" class="w-full" autocomplete="off" />
          </UFormField>

          <UFormField
            label="Expires on"
            name="expires"
            hint="Optional. The waiver stops at the end of this day, UTC."
            :error="waiverErrors.expiresOn || undefined"
          >
            <UInput v-model="waiverDraft.expiresOn" name="expires" type="date" class="w-full" />
          </UFormField>
        </form>
      </template>

      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton label="Cancel" variant="ghost" color="neutral" :disabled="pending" @click="creating = false" />
          <UButton label="Create waiver" :loading="pending" @click="createWaiver" />
        </div>
      </template>
    </UModal>

    <ConfirmTyped
      v-model:open="revokeOpen"
      title="Revoke waiver?"
      :message="revokeMessage"
      :expected="revokeName"
      confirm-label="Revoke waiver"
      :loading="revoking"
      @confirm="revokeWaiver"
    />
  </div>
</template>
