import { ApiError } from '~/composables/useApi'
import { isLoginPath } from '~/utils/loginPath'

export default defineNuxtRouteMiddleware(async (to) => {
  if (isLoginPath(to.path)) return

  const { refresh } = useMe()
  try {
    await refresh()
  } catch (err) {
    if (err instanceof ApiError && err.status === 401) {
      return navigateTo(`/login?reason=expired&next=${encodeURIComponent(to.fullPath)}`)
    }
    throw err
  }
})
