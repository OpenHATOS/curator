import { describe, it, expect } from 'vitest'
import { crateCreditLine, findCrateCreditLine, repoCreditLine, repoKindLabel, upstreamHost } from '~/utils/credit'
import { upstreamHealthSentence } from '~/utils/health'
import type { CreditRepo } from '~/utils/credit'

const remoteRepo: CreditRepo = {
  name: 'crates-io',
  kind: 'remote',
  members: [],
  remote: {
    upstream_index_url: 'https://index.crates.io/',
    metadata_ttl_secs: 600,
    negative_ttl_secs: 300,
    mirror_upstream_yanks: true,
  },
}

const localRepo: CreditRepo = {
  name: 'private',
  kind: 'local',
  members: [],
}

const virtualRepo: CreditRepo = {
  name: 'rust',
  kind: 'virtual',
  members: ['private', 'crates-io'],
}

describe('credit utils', () => {
  it('formats remote repo credit line with upstream host', () => {
    expect(repoCreditLine(remoteRepo)).toBe('On loan from index.crates.io')
  })

  it('formats remote repo credit line with port when present', () => {
    expect(
      repoCreditLine({
        ...remoteRepo,
        remote: { ...remoteRepo.remote!, upstream_index_url: 'http://127.0.0.1:8081/index/' },
      }),
    ).toBe('On loan from 127.0.0.1:8081')
  })

  it('falls back to repo name when remote settings lack a URL', () => {
    expect(repoCreditLine({ name: 'mirror', kind: 'remote', members: [], remote: null })).toBe(
      'On loan from mirror',
    )
    expect(upstreamHost('not-a-url')).toBe('not-a-url')
    expect(upstreamHost(null)).toBe('')
  })

  it('formats local repo credit line as permanent collection', () => {
    expect(repoCreditLine(localRepo)).toBe('Permanent collection · private')
  })

  it('formats virtual repo credit line with hanging order in precedence order', () => {
    expect(repoCreditLine(virtualRepo)).toBe('Hanging order: private → crates-io')
    expect(repoCreditLine({ ...virtualRepo, members: [] })).toBe('Hanging order: no members')
  })

  it('gives a crate the credit line of the repo that owns it', () => {
    expect(crateCreditLine(remoteRepo)).toBe('On loan from index.crates.io')
    expect(crateCreditLine(localRepo)).toBe('Permanent collection · private')
    expect(findCrateCreditLine('crates-io', [localRepo, remoteRepo])).toBe('On loan from index.crates.io')
    expect(findCrateCreditLine('private', [localRepo, remoteRepo])).toBe('Permanent collection · private')
    expect(findCrateCreditLine('unknown', [localRepo])).toBe('Collection · unknown')
  })

  it('maps repo kinds to readable labels', () => {
    expect(repoKindLabel('remote')).toBe('Remote cache')
    expect(repoKindLabel('local')).toBe('Local collection')
    expect(repoKindLabel('virtual')).toBe('Virtual registry')
  })
})

describe('upstreamHealthSentence', () => {
  it('handles empty, healthy, single failing, and multiple failing upstreams', () => {
    expect(upstreamHealthSentence([])).toBe('No remote sources configured; serving local collections.')
    expect(upstreamHealthSentence([{ repo: 'crates-io', ok: true }])).toBe(
      'cargo is safe: every source answering.',
    )
    expect(upstreamHealthSentence([{ repo: 'crates-io', ok: false, last_error: 'timeout' }])).toBe(
      'crates-io is unreachable: serving from cache.',
    )
    expect(
      upstreamHealthSentence([
        { repo: 'crates-io', ok: false },
        { repo: 'mirror', ok: false },
      ]),
    ).toBe('crates-io, mirror are unreachable: serving from cache.')
  })
})
