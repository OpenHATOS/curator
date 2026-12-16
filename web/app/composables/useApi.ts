import type { Me } from '~/types'
import { isLoginPath } from '~/utils/loginPath'

export class ApiError extends Error {
  readonly status: number
  readonly detail: string

  constructor(status: number, detail: string) {
    super(detail)
    this.name = 'ApiError'
    this.status = status
    this.detail = detail
  }
}

type Method = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE'

/**
 * Paths where a 401 must not redirect to /login. The login POST reports a
 * wrong password with a 401 that the login page shows itself. The session
 * check is handled by the auth middleware, which knows the destination path.
 * A 401 from logout means the session is already gone; the layout signs out.
 */
const NO_REDIRECT_ON_401 = new Set([
  '/api/v1/auth/login',
  '/api/v1/auth/me',
  '/api/v1/auth/logout',
])

interface ErrorBody {
  errors?: { detail?: unknown }[]
}

function detailFrom(data: unknown, fallback: string): string {
  const errors = (data as ErrorBody | null | undefined)?.errors
  if (!Array.isArray(errors)) return fallback
  const details = errors
    .map((entry) => entry.detail)
    .filter((detail): detail is string => typeof detail === 'string' && detail.length > 0)
  return details.length > 0 ? details.join('; ') : fallback
}

/**
 * The single entry point for calls to the curator API. Sends the session
 * cookie, sends a 401 to /login with reason=expired and throws ApiError for
 * every failure.
 */
export function useApi() {
  const route = useRoute()

  async function send<T>(method: Method, path: string, body?: object): Promise<T> {
    try {
      return await $fetch<T>(path, { method, body, credentials: 'include' })
    } catch (err) {
      const fetchError = err as {
        status?: number
        statusCode?: number
        data?: unknown
        message?: string
      }
      const status = fetchError.status ?? fetchError.statusCode ?? 0
      const apiError = new ApiError(
        status,
        detailFrom(fetchError.data, fetchError.message ?? 'Request failed'),
      )
      if (status === 401 && !NO_REDIRECT_ON_401.has(path) && !isLoginPath(route.path)) {
        // The cached user belongs to the ended session, so it is dropped before the redirect.
        useState<Me | null>('me', () => null).value = null
        await navigateTo(`/login?reason=expired&next=${encodeURIComponent(route.fullPath)}`)
      } else if (status === 403 && path !== '/api/v1/auth/me') {
        // Refresh cached identity so obsolete owner controls disappear on demotion or outage cap.
        try {
          useState<Me | null>('me', () => null).value = await $fetch<Me>('/api/v1/auth/me', {
            credentials: 'include',
          })
        } catch (refreshErr) {
          const refreshStatus =
            (refreshErr as { status?: number; statusCode?: number }).status ??
            (refreshErr as { statusCode?: number }).statusCode ??
            0
          if (refreshStatus === 401 || refreshStatus === 403) {
            useState<Me | null>('me', () => null).value = null
            if (refreshStatus === 401 && !isLoginPath(route.path)) {
              await navigateTo(`/login?reason=expired&next=${encodeURIComponent(route.fullPath)}`)
            }
          }
        }
      }
      throw apiError
    }
  }

  return {
    get: <T>(path: string) => send<T>('GET', path),
    post: <T>(path: string, body: object) => send<T>('POST', path, body),
    put: <T>(path: string, body: object) => send<T>('PUT', path, body),
    patch: <T>(path: string, body: object) => send<T>('PATCH', path, body),
    del: <T>(path: string) => send<T>('DELETE', path),
  }
}
