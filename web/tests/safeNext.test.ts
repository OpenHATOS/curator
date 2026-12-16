import { describe, it, expect } from 'vitest'
import { safeNext } from '~/utils/safeNext'

const cases: [unknown, string][] = [
  ['//evil.com', '/'],
  ['/\\evil.com', '/'],
  ['/\tevil.com', '/'],
  ['/\nevil.com', '/'],
  ['/\revil.com', '/'],
  ['/repos\t', '/'],
  ['/repos\n?x=1', '/'],
  ['https://evil.example/steal', '/'],
  ['javascript:alert(1)', '/'],
  ['', '/'],
  [undefined, '/'],
  [null, '/'],
  [['/repos'], '/'],
  [['/repos', '/crates'], '/'],
  ['/repos?x=1', '/repos?x=1'],
]

describe('safeNext', () => {
  it.each(cases)('safeNext(%j) is %j', (input, expected) => {
    expect(safeNext(input)).toBe(expected)
  })
})
