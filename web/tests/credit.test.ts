import { describe, it, expect } from 'vitest'
import { crateCreditLine, findCrateCreditLine, repoCreditLine, repoKindLabel, upstreamHost } from '~/utils/credit'
import { upstreamHealthSentence } from '~/utils/health'
import {
  latestPublishByRepo,
  repoLabelKindLine,
  repoLabelState,
  repoLabelStateLine,
  sortReposByPrecedence,
} from '~/utils/repoLabels'
import type { CreditRepo } from '~/utils/credit'
import type { AuditEntry, Repo, UpstreamHealth } from '~/types'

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

describe('repo label helpers', () => {
  const created = '2026-01-01T00:00:00Z'
  const now = Date.parse('2026-12-16T12:00:00Z')
  const fullLocal: Repo = { ...localRepo, created_at: created }
  const fullRemote: Repo = { ...remoteRepo, created_at: created }
  const fullVirtual: Repo = { ...virtualRepo, created_at: created }

  it('keeps remote host out of the kind line so it appears once in the credit line', () => {
    expect(repoLabelKindLine(fullRemote)).toBe('Remote cache')
    expect(repoLabelKindLine(fullLocal)).toBe('Local collection')
    expect(repoLabelKindLine(fullVirtual)).toBe('Virtual registry · 2 sources')
    expect(repoLabelKindLine({ ...fullVirtual, members: ['private'] })).toBe('Virtual registry · 1 source')
  })

  it('formats live state lines for local, virtual, and remote repos', () => {
    const upstreams = new Map<string, UpstreamHealth>([
      ['crates-io', { repo: 'crates-io', ok: true, last_checked_at: '2026-12-16T11:55:00Z' }],
      ['failing', { repo: 'failing', ok: false, last_error: 'timeout' }],
    ])
    const counts = new Map<string, number>([
      ['private', 3],
      ['solo', 1],
    ])
    const audit: AuditEntry[] = [
      { id: 1, at: '2026-12-16T11:50:00Z', actor: 'ci', action: 'token.create', target: 'private/tok', details: {} },
      { id: 2, at: '2026-12-16T11:00:00Z', actor: 'ci', action: 'crate.publish', target: 'private/foo/0.1.0', details: {} },
      { id: 3, at: '2026-12-16T11:55:00Z', actor: 'ci', action: 'crate.publish', target: 'private-other/bar/0.1.0', details: {} },
    ]
    const publishMap = latestPublishByRepo(audit)

    expect(
      repoLabelStateLine(fullLocal, {
        upstreamByRepo: upstreams,
        localCrateCounts: counts,
        lastPublishByRepo: publishMap,
        now,
      }),
    ).toBe('3 crates · last publish 1 hour ago')
    expect(
      repoLabelStateLine({ ...fullLocal, name: 'solo' }, {
        upstreamByRepo: upstreams,
        localCrateCounts: counts,
        now,
      }),
    ).toBe('1 crate')
    expect(
      repoLabelStateLine(fullVirtual, { upstreamByRepo: upstreams, localCrateCounts: counts, now }),
    ).toBe('Serves first: private')
    expect(
      repoLabelStateLine({ ...fullVirtual, members: [] }, { upstreamByRepo: upstreams, localCrateCounts: counts, now }),
    ).toBe('No members')
    expect(
      repoLabelStateLine(fullRemote, { upstreamByRepo: upstreams, localCrateCounts: counts, now }),
    ).toBe('Checked 5 minutes ago')
    expect(
      repoLabelStateLine({ ...fullRemote, name: 'failing' }, { upstreamByRepo: upstreams, localCrateCounts: counts, now }),
    ).toBe('Serving cache · timeout')
    expect(repoLabelState(fullVirtual, upstreams)).toBe('healthy')
    expect(repoLabelState({ ...fullVirtual, members: ['private', 'failing'] }, upstreams)).toBe('degraded')
  })

  it('orders repos in precedence order: virtual members first, then virtual repo, then standalone', () => {
    const standalone: Repo = { name: 'archive', kind: 'local', members: [], created_at: created }
    const alphabetical = [standalone, fullRemote, fullLocal, fullVirtual]
    expect(sortReposByPrecedence(alphabetical).map((r) => r.name)).toEqual([
      'private',
      'crates-io',
      'rust',
      'archive',
    ])
  })
})
