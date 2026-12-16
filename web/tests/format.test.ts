import { describe, it, expect } from 'vitest'
import { formatBytes, formatRelative } from '~/utils/format'

describe('formatBytes', () => {
  it.each([
    [0, '0 B'],
    [1023, '1023 B'],
    [1024, '1.0 KiB'],
    [1536, '1.5 KiB'],
    [1024 ** 2, '1.0 MiB'],
    [5 * 1024 ** 3, '5.0 GiB'],
    [2048 * 1024 ** 3, '2048.0 GiB'],
  ])('formatBytes(%i) is %s', (bytes, expected) => {
    expect(formatBytes(bytes)).toBe(expected)
  })
})

describe('formatRelative', () => {
  const now = Date.parse('2026-12-15T12:00:00Z')

  it('past time is relative to now', () => {
    expect(formatRelative('2026-12-15T11:55:00Z', now)).toBe('5 minutes ago')
  })

  it('future time is relative to now', () => {
    expect(formatRelative('2026-12-15T12:00:30Z', now)).toBe('in 30 seconds')
  })
})
