import { ApiError } from '~/composables/useApi'
import type { Me } from '~/types'

/**
 * The signed-in user, cached in one shared state entry. The auth middleware,
 * the layout and the write controls all read the same copy. It is refreshed
 * on navigation and on 403 responses, and dropped by `clear()` on logout or
 * a 401.
 */
export function useMe() {
  const me = useState<Me | null>('me', () => null)
  const seq = useState<number>('me-seq', () => 0)
  const isOwner = computed(() => me.value?.role === 'owner')

  function commit(token: number, next: Me | null) {
    if (token === seq.value) {
      me.value = next
    }
  }

  /** Fetches /api/v1/auth/me, replacing whatever is cached unless superseded. */
  async function refresh(): Promise<Me> {
    const token = ++seq.value
    try {
      const next = await useApi().get<Me>('/api/v1/auth/me')
      commit(token, next)
      return next
    } catch (err) {
      if (err instanceof ApiError && (err.status === 401 || err.status === 403)) {
        commit(token, null)
      }
      throw err
    }
  }

  /**
   * Fetches the user only when nothing is cached. A failure leaves the cache
   * empty, so write controls stay hidden. The middleware handles the redirect.
   */
  async function load(): Promise<void> {
    if (me.value) return
    try {
      await refresh()
    } catch {
      // Stays signed out in the UI; the middleware sends the user to /login.
    }
  }

  function clear() {
    seq.value += 1
    me.value = null
  }

  return { me, isOwner, load, refresh, clear }
}
