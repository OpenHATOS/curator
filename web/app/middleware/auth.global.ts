import type { Me } from '~/types'

export default defineNuxtRouteMiddleware(async (to) => {
  if (to.path === '/login') return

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
