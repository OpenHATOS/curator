import { describe, it, expect } from 'vitest'
import { buildCargoSnippet } from '~/utils/cargoSnippet'

describe('buildCargoSnippet', () => {
  it('snippet_matches_spec', () => {
    const { config } = buildCargoSnippet({
      base: 'https://c.example',
      virtualRepo: 'rust',
      registryName: 'curator',
    })

    expect(config).toContain('# .cargo/config.toml')
    expect(config).toContain('[registries.curator]')
    expect(config).toContain('index = "sparse+https://c.example/r/rust/index/"')
    expect(config).toContain('credential-provider = ["cargo:token"]')
    expect(config).toContain('[source.crates-io]')
    expect(config).toContain('replace-with = "curator"')
  })

  it('snippet_strips_trailing_slash', () => {
    const { config } = buildCargoSnippet({
      base: 'https://c.example/',
      virtualRepo: 'rust',
      registryName: 'curator',
    })

    expect(config).not.toContain('//r/')
    expect(config).toContain('index = "sparse+https://c.example/r/rust/index/"')
  })

  it('login_and_notes_use_the_registry_name', () => {
    const { login, notes } = buildCargoSnippet({
      base: 'https://c.example',
      virtualRepo: 'rust',
      registryName: 'corp',
    })

    expect(login).toBe('cargo login --registry corp <token>')
    expect(notes).toHaveLength(2)
    expect(notes[0]).toContain('`--registry corp`')
    expect(notes[1]).toContain('1.74')
  })
})
