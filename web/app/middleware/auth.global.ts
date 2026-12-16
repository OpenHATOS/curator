import type { Me } from '~/types'

// The static server redirects /login to /login/, so compare without the trailing slash.
function isLoginPath(path: string): boolean {
  return path.replace(/\/+$/, '') === '/login'
}

export default defineNuxtRouteMiddleware(async (to) => {
  if (isLoginPath(to.path)) return

  const me = useState<Me | null>('me', () => null)
  if (me.value) return

  try {
    me.value = await useApi().get<Me>('/api/v1/auth/me')
  } catch (err) {
    if (err instanceof ApiError && err.status === 401) {
      return navigateTo(`/login?next=${encodeURIComponent(to.fullPath)}`)
    }
    throw err
  }
})
