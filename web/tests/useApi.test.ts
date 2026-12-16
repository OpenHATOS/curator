import { describe, it, expect, vi } from 'vitest'
import { registerEndpoint, mockNuxtImport } from '@nuxt/test-utils/runtime'
import { setResponseStatus } from 'h3'
import { ApiError, useApi } from '~/composables/useApi'

const { navigateTo } = vi.hoisted(() => ({ navigateTo: vi.fn() }))
mockNuxtImport('navigateTo', () => navigateTo)

describe('useApi', () => {
  it('redirects_to_login_on_401', async () => {
    registerEndpoint('/api/v1/admin/repos', (event) => {
      setResponseStatus(event, 401)
      return { errors: [{ detail: 'Unauthorized' }] }
    })

    const api = useApi()
    await expect(api.get('/api/v1/admin/repos')).rejects.toMatchObject({ status: 401 })

    const next = encodeURIComponent(useRoute().fullPath)
    expect(navigateTo).toHaveBeenCalledWith(`/login?reason=expired&next=${next}`)
  })

  it('401_drops_the_cached_user', async () => {
    registerEndpoint('/api/v1/admin/repos', (event) => {
      setResponseStatus(event, 401)
      return { errors: [{ detail: 'Unauthorized' }] }
    })
    const cached = useState<{ username: string; role: string; kind: string } | null>('me', () => null)
    cached.value = { username: 'admin', role: 'owner', kind: 'password' }

    await expect(useApi().get('/api/v1/admin/repos')).rejects.toMatchObject({ status: 401 })

    expect(cached.value).toBeNull()
  })

  it('api_error_detail', async () => {
    registerEndpoint('/api/v1/admin/conflict', (event) => {
      setResponseStatus(event, 409)
      return { errors: [{ detail: 'x' }] }
    })

    const error = await useApi()
      .post('/api/v1/admin/conflict', {})
      .catch((err: unknown) => err)
    expect(error).toBeInstanceOf(ApiError)
    expect(error).toMatchObject({ status: 409, detail: 'x' })
  })

  it('401_on_login_page_with_trailing_slash_does_not_redirect', async () => {
    registerEndpoint('/api/v1/admin/slash', (event) => {
      setResponseStatus(event, 401)
      return { errors: [{ detail: 'Unauthorized' }] }
    })
    await useRouter().push('/login/')
    navigateTo.mockClear()

    await expect(useApi().get('/api/v1/admin/slash')).rejects.toMatchObject({ status: 401 })

    expect(navigateTo).not.toHaveBeenCalled()
  })

  it('older_identity_refresh_does_not_overwrite_newer_refresh_or_clear', async () => {
    let resolveSlow!: (value: { username: string; role: string; kind: string }) => void
    const slowMe = new Promise<{ username: string; role: string; kind: string }>((resolve) => {
      resolveSlow = resolve
    })
    let callCount = 0
    registerEndpoint('/api/v1/auth/me', () => {
      callCount += 1
      if (callCount === 1) {
        return slowMe
      }
      return { username: 'octo', role: 'member', kind: 'github' }
    })
    registerEndpoint('/api/v1/admin/settings', (event) => {
      setResponseStatus(event, 403)
      return { errors: [{ detail: 'forbidden' }] }
    })

    const cached = useState<{ username: string; role: string; kind: string } | null>('me', () => null)
    cached.value = null
    const { refresh, clear } = useMe()

    // Start an older refresh that will return stale 'owner' later.
    const olderRefresh = refresh()
    // Meanwhile a 403 triggers a newer refresh that resolves immediately as 'member'.
    await expect(useApi().get('/api/v1/admin/settings')).rejects.toMatchObject({ status: 403 })
    expect(cached.value).toEqual({ username: 'octo', role: 'member', kind: 'github' })

    // Resolving the older refresh must not restore stale 'owner'.
    resolveSlow({ username: 'octo', role: 'owner', kind: 'github' })
    await olderRefresh
    expect(cached.value).toEqual({ username: 'octo', role: 'member', kind: 'github' })

    // Also verify clear() cancels an in-flight refresh.
    let resolveAfterClear!: (value: { username: string; role: string; kind: string }) => void
    callCount = 0
    const slowAfterClear = new Promise<{ username: string; role: string; kind: string }>((resolve) => {
      resolveAfterClear = resolve
    })
    registerEndpoint('/api/v1/auth/me', () => slowAfterClear)

    const inFlight = refresh()
    clear()
    expect(cached.value).toBeNull()
    resolveAfterClear({ username: 'octo', role: 'owner', kind: 'github' })
    await inFlight
    expect(cached.value).toBeNull()
  })
})
