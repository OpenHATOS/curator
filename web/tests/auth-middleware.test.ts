import { describe, it, expect, vi, beforeEach } from 'vitest'
import { registerEndpoint, mockNuxtImport } from '@nuxt/test-utils/runtime'
import { setResponseStatus } from 'h3'
import authMiddleware from '~/middleware/auth.global'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

// The middleware only reads `path` and `fullPath` from the route.
function run(path: string) {
  const to = { path, fullPath: path } as unknown as Parameters<typeof authMiddleware>[0]
  return authMiddleware(to, {} as Parameters<typeof authMiddleware>[1])
}

describe('auth middleware', () => {
  beforeEach(() => {
    navigateTo.mockClear()
  })

  it('login_page_with_trailing_slash_is_not_protected', async () => {
    // The static server redirects /login to /login/. The login page must still
    // be exempt, or a signed-in user is sent back to /login?reason=expired&next=/login/.
    registerEndpoint('/api/v1/auth/me', (event) => {
      setResponseStatus(event, 401)
      return { errors: [{ detail: 'Unauthorized' }] }
    })

    await run('/login/')

    expect(navigateTo).not.toHaveBeenCalled()
  })

  it('protected_page_with_anonymous_session_redirects_to_login', async () => {
    registerEndpoint('/api/v1/auth/me', (event) => {
      setResponseStatus(event, 401)
      return { errors: [{ detail: 'Unauthorized' }] }
    })

    await run('/repos/')

    expect(navigateTo).toHaveBeenCalledWith('/login?reason=expired&next=%2Frepos%2F')
  })

  it('login_page_without_trailing_slash_is_not_protected', async () => {
    registerEndpoint('/api/v1/auth/me', (event) => {
      setResponseStatus(event, 401)
      return { errors: [{ detail: 'Unauthorized' }] }
    })

    await run('/login')

    expect(navigateTo).not.toHaveBeenCalled()
  })

  it('path_that_only_starts_with_login_is_protected', async () => {
    registerEndpoint('/api/v1/auth/me', (event) => {
      setResponseStatus(event, 401)
      return { errors: [{ detail: 'Unauthorized' }] }
    })

    await run('/loginx')

    expect(navigateTo).toHaveBeenCalledWith('/login?reason=expired&next=%2Floginx')
  })

  it('refreshes_cached_role_on_navigation_within_spa_session', async () => {
    const me = useState<{ username: string; kind: string; role: string } | null>('me', () => null)
    me.value = { username: 'octo', kind: 'github', role: 'owner' }
    registerEndpoint('/api/v1/auth/me', () => ({ username: 'octo', kind: 'github', role: 'member' }))

    await run('/repos')

    expect(me.value).toEqual({ username: 'octo', kind: 'github', role: 'member' })
    expect(navigateTo).not.toHaveBeenCalled()
  })

  it('clears_cached_user_and_redirects_when_session_expires_before_navigation', async () => {
    const me = useState<{ username: string; kind: string; role: string } | null>('me', () => null)
    me.value = { username: 'octo', kind: 'github', role: 'owner' }
    registerEndpoint('/api/v1/auth/me', (event) => {
      setResponseStatus(event, 401)
      return { errors: [{ detail: 'Unauthorized' }] }
    })

    await run('/repos')

    expect(me.value).toBeNull()
    expect(navigateTo).toHaveBeenCalledWith('/login?reason=expired&next=%2Frepos')
  })
})
