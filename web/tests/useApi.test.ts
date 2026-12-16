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
})
