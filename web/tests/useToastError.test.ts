import { describe, it, expect, vi, beforeEach } from 'vitest'
import { mockNuxtImport } from '@nuxt/test-utils/runtime'
import { ApiError } from '~/composables/useApi'
import { useToastError } from '~/composables/useToastError'

const { add } = vi.hoisted(() => ({ add: vi.fn() }))
mockNuxtImport('useToast', () => () => ({ add }))

describe('useToastError', () => {
  beforeEach(() => {
    add.mockClear()
  })

  it('skips_the_toast_for_401_because_the_redirect_explains_it', () => {
    useToastError()(new ApiError(401, 'Unauthorized'))

    expect(add).not.toHaveBeenCalled()
  })

  it('shows_the_server_detail_for_other_errors', () => {
    useToastError()(new ApiError(409, 'name already taken'))

    expect(add).toHaveBeenCalledWith({
      title: 'Error',
      description: 'name already taken',
      color: 'error',
    })
  })
})
