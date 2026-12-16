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
  const isOwner = computed(() => me.value?.role === 'owner')

  /** Fetches /api/v1/auth/me, replacing whatever is cached. */
  async function refresh(): Promise<Me> {
    try {
      me.value = await useApi().get<Me>('/api/v1/auth/me')
      return me.value
    } catch (err) {
      if (err instanceof ApiError && (err.status === 401 || err.status === 403)) {
        me.value = null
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
    me.value = null
  }

  return { me, isOwner, load, refresh, clear }
}
