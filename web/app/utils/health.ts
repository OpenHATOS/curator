import type { UpstreamHealth } from '~/types'

/**
 * Derives a plain-language health sentence from the upstream checks returned by `/api/v1/admin/stats`.
 */
export function upstreamHealthSentence(upstreams: readonly UpstreamHealth[]): string {
  if (upstreams.length === 0) {
    return 'No remote sources configured; serving local collections.'
  }
  const failing = upstreams.filter((entry) => !entry.ok)
  if (failing.length === 0) {
    return 'cargo is safe: every source answering.'
  }
  if (failing.length === 1) {
    return `${failing[0]!.repo} is unreachable: serving from cache.`
  }
  return `${failing.map((entry) => entry.repo).join(', ')} are unreachable: serving from cache.`
}
