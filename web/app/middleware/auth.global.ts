import { isLoginPath } from '~/utils/loginPath'

export default defineNuxtRouteMiddleware(async (to) => {
  if (isLoginPath(to.path)) return

  const { me, refresh } = useMe()
  if (me.value) return

  try {
    await refresh()
  } catch (err) {
    if (err instanceof ApiError && err.status === 401) {
      return navigateTo(`/login?reason=expired&next=${encodeURIComponent(to.fullPath)}`)
    }
    throw err
  }
})
