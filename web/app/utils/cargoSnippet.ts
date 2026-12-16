export interface CargoSnippetInput {
  /** The server's public base URL, such as https://curator.example. A trailing slash is dropped. */
  base: string
  /** The virtual repo that cargo reads from. */
  virtualRepo: string
  /** The name cargo uses for the registry. */
  registryName: string
}

export interface CargoSnippet {
  /** The contents of `.cargo/config.toml`. */
  config: string
  /** The command that stores a token for the registry. */
  login: string
  /** Notes to show under the snippet. Their wording matches `curator setup`. */
  notes: string[]
}

/**
 * Builds the client setup text for a virtual repo. The wording matches the
 * spec's client setup block and the output of `curator setup`.
 */
export function buildCargoSnippet({ base, virtualRepo, registryName }: CargoSnippetInput): CargoSnippet {
  const origin = base.replace(/\/+$/, '')
  const config = [
    '# .cargo/config.toml',
    `[registries.${registryName}]`,
    `index = "sparse+${origin}/r/${virtualRepo}/index/"`,
    'credential-provider = ["cargo:token"]',
    '',
    '[source.crates-io]',
    `replace-with = "${registryName}"`,
  ].join('\n')

  return {
    config,
    login: `cargo login --registry ${registryName} <token>`,
    notes: [
      `crates-io is replaced, so always pass \`--registry ${registryName}\` to cargo publish/search.`,
      'Requires cargo ≥ 1.74.',
    ],
  }
}
