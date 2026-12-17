import type { CollectionState } from '~/components/CollectionLabel.vue'
import type { AuditEntry, PageCrateSummary, Repo, UpstreamHealth } from '~/types'

export type LabelRepo = Pick<Repo, 'name' | 'kind' | 'members'>

/** Kind line shown beneath a collection title (remote host lives in the credit line only). */
export function repoLabelKindLine(repo: Pick<Repo, 'kind' | 'members'>): string {
  if (repo.kind === 'virtual') {
    const count = repo.members.length
    return `Virtual registry · ${count} ${count === 1 ? 'source' : 'sources'}`
  }
  return repoKindLabel(repo.kind)
}

/** Live health state for a repository label dot and border. */
export function repoLabelState(
  repo: LabelRepo,
  upstreamByRepo: ReadonlyMap<string, UpstreamHealth>,
): CollectionState {
  if (repo.kind === 'remote') {
    const up = upstreamByRepo.get(repo.name)
    return up && !up.ok ? 'degraded' : 'healthy'
  }
  if (repo.kind === 'virtual') {
    const degradedMember = repo.members.some((member) => {
      const up = upstreamByRepo.get(member)
      return up !== undefined && !up.ok
    })
    return degradedMember ? 'degraded' : 'healthy'
  }
  return 'healthy'
}

/** Maps each local repository name to the timestamp of its newest `crate.publish` audit entry. */
export function latestPublishByRepo(audit: readonly AuditEntry[]): Map<string, string> {
  const latest = new Map<string, string>()
  for (const entry of audit) {
    if (entry.action !== 'crate.publish') continue
    const slash = entry.target.indexOf('/')
    if (slash <= 0) continue
    const repoName = entry.target.slice(0, slash)
    const existing = latest.get(repoName)
    if (!existing || Date.parse(entry.at) > Date.parse(existing)) {
      latest.set(repoName, entry.at)
    }
  }
  return latest
}

export interface RepoStateLineOptions {
  upstreamByRepo: ReadonlyMap<string, UpstreamHealth>
  localCrateCounts: ReadonlyMap<string, number>
  lastPublishByRepo?: ReadonlyMap<string, string>
  now?: number
}

/** Live state line shown above the credit rule on a collection label. */
export function repoLabelStateLine(repo: LabelRepo, options: RepoStateLineOptions): string {
  if (repo.kind === 'local') {
    const count = options.localCrateCounts.get(repo.name)
    const countPart =
      count !== undefined ? (count === 1 ? '1 crate' : `${count.toLocaleString()} crates`) : ''
    const lastPublish = options.lastPublishByRepo?.get(repo.name)
    const publishPart = lastPublish ? `last publish ${formatRelative(lastPublish, options.now)}` : ''
    if (countPart && publishPart) return `${countPart} · ${publishPart}`
    return countPart || publishPart
  }

  if (repo.kind === 'remote') {
    const up = options.upstreamByRepo.get(repo.name)
    if (!up) return 'Not checked yet'
    if (!up.ok) {
      return up.last_error ? `Serving cache · ${up.last_error}` : 'Serving from cache'
    }
    return up.last_checked_at
      ? `Checked ${formatRelative(up.last_checked_at, options.now)}`
      : 'Not checked yet'
  }

  const first = repo.members[0]
  return first ? `Serves first: ${first}` : 'No members'
}

/**
 * Orders repositories in precedence order: each virtual repo's members in
 * hanging order, followed by the virtual repo(s), then any remaining repos.
 */
export function sortReposByPrecedence<T extends LabelRepo>(repos: readonly T[]): T[] {
  const byName = new Map(repos.map((repo) => [repo.name, repo]))
  const seen = new Set<string>()
  const ordered: T[] = []
  const virtuals = repos.filter((repo) => repo.kind === 'virtual')

  const pushUnique = (repo: T | undefined) => {
    if (!repo || seen.has(repo.name)) return
    seen.add(repo.name)
    ordered.push(repo)
  }

  for (const virtualRepo of virtuals) {
    for (const memberName of virtualRepo.members) {
      pushUnique(byName.get(memberName))
    }
  }
  for (const virtualRepo of virtuals) {
    pushUnique(virtualRepo)
  }
  for (const repo of repos) {
    pushUnique(repo)
  }

  return ordered
}

/** Fetches total crate counts for each local repository via `per_page=1`. */
export async function fetchLocalCrateCounts(
  get: <T>(path: string) => Promise<T>,
  repos: readonly Pick<Repo, 'name' | 'kind'>[],
): Promise<Map<string, number>> {
  const locals = repos.filter((repo) => repo.kind === 'local')
  const entries = await Promise.all(
    locals.map(async (repo) => {
      const page = await get<PageCrateSummary>(
        `/api/v1/admin/crates?repo=${encodeURIComponent(repo.name)}&per_page=1`,
      ).catch(() => null)
      return page ? ([repo.name, page.total] as const) : null
    }),
  )
  const counts = new Map<string, number>()
  for (const entry of entries) {
    if (entry) counts.set(entry[0], entry[1])
  }
  return counts
}
