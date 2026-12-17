import type { Repo, RepoKind } from '~/types'

export type CreditRepo = Pick<Repo, 'kind' | 'name' | 'members' | 'remote'>

/** Extracts the host from an upstream index URL, falling back to the raw string when unparseable. */
export function upstreamHost(url?: string | null): string {
  const trimmed = url?.trim()
  if (!trimmed) return ''
  try {
    return new URL(trimmed).host
  } catch {
    return trimmed
  }
}

/**
 * Returns the gallery credit line for a repository:
 * - remote: "On loan from <upstream host>"
 * - local: "Permanent collection · <repo name>"
 * - virtual: "Hanging order: a → b → c"
 */
export function repoCreditLine(repo: CreditRepo): string {
  if (repo.kind === 'remote') {
    const host = upstreamHost(repo.remote?.upstream_index_url)
    return host ? `On loan from ${host}` : `On loan from ${repo.name}`
  }
  if (repo.kind === 'local') {
    return `Permanent collection · ${repo.name}`
  }
  if (repo.members.length === 0) {
    return 'Hanging order: no members'
  }
  return `Hanging order: ${repo.members.join(' → ')}`
}

/** Returns the credit line for a crate, which is the credit line of the repo that owns it. */
export function crateCreditLine(repo: CreditRepo): string {
  return repoCreditLine(repo)
}

/**
 * Looks up the owning repository by name and returns its credit line.
 * Falls back to the repo name when the repository list has not loaded yet.
 */
export function findCrateCreditLine(repoName: string, repos: readonly CreditRepo[]): string {
  const owner = repos.find((entry) => entry.name === repoName)
  if (owner) return crateCreditLine(owner)
  return `Collection · ${repoName}`
}

/** Human-readable kind label placed below a collection title. */
export function repoKindLabel(kind: RepoKind): string {
  if (kind === 'remote') return 'Remote cache'
  if (kind === 'local') return 'Local collection'
  return 'Virtual registry'
}
