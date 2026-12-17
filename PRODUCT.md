# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

- **Primary:** the owner, Kerry. As the OpenHATOS org owner, Kerry is curator's admin and opens the web UI now and then rather than every day. The visits are to check the registry is healthy, adjust which source owns crate names, look up a crate, or issue or revoke a token.
- **Secondary:** OpenHATOS org members who sign in with GitHub. They get read-only access, so the UI must work well without the admin controls.
- **Not UI users:** CI and cargo. They reach curator through the cargo sparse-registry protocol and API tokens, never through the browser.

## Product Purpose

Curator is a self-hosted cargo registry for one owner and their CI. It does three things:

- It caches crates.io as a pull-through proxy, so builds survive a crates.io outage or a yanked crate.
- It hosts private crates in a local registry.
- It serves a virtual registry that resolves each crate name from these sources in a configurable order of precedence.

It exists so the owner gets supply-chain control and caching like JFrog Artifactory, limited to Rust and cargo. Blocking and approving open-source crates is planned, not built.

**Success:** cargo builds never break because of upstream trouble. The owner can see at a glance whether that is true and fix it quickly when it isn't.

## Positioning

- **Name ownership is strict.** The highest source in the precedence order that has a crate name owns it outright. Versions are never merged across sources.
- **It fails closed.** When ownership or upstream state is uncertain, curator refuses rather than guessing.
- **Access comes from GitHub org roles.** Org owners get full admin, members get read. Access is kept read-only through GitHub outages, and elevated access expires 24 hours after the last confirmed check.

## Operating Context

- Deployed on the owner's OVHcloud VPS beside zorva. It is reachable only on the owner's tailnet at `https://curator.tailb56d83.ts.net/`.
- **Repos:** the defaults are `crates-io` (remote cache), `private` (local) and `rust` (virtual: `private` first, then `crates-io`).
- **Typical visits:**
  - checking upstream health and cache state (stale answers, cached not-founds, 503s)
  - reordering the members of a virtual registry
  - browsing crates, versions and yanks, and overriding a yank
  - creating CI and personal tokens and revoking them
  - reading the audit log
- The `curator` CLI and the MCP server cover the same API. The UI is for looking and occasional changes, not bulk work.

## Capabilities and Constraints

- The web UI is a Nuxt 4 SPA built with Nuxt UI (v4) and Lucide icons bundled locally, with no runtime icon CDN. The server serves it as static files, with no SSR.
- **Roles:** `owner` (read, publish, admin) and `member` (read). A "read-only during outage" state exists. The admin password is an optional break-glass sign-in.
- **Pages today:** dashboard, setup (cargo config snippets), repos (list, detail, new), crates (per repo), tokens, audit and settings, plus login.
- **Precedence:** the virtual registry's member order is the key decision. Reordering it changes which source owns a crate name.
- **Undecided:** curation features (approving or blocking crates) are out of scope for now.

## Brand Commitments

- Curator belongs to the **OpenHATOS family** alongside zorva, the org's device-management server and console. It should feel related to zorva's console without copying it.
- No curator logo or name treatment exists yet.

## Evidence on Hand

- A real deployment with real cached crates, such as serde, syn and tokio. There are no customers, testimonials or metrics, and none should be invented.
- The README documents cargo setup, CLI and MCP usage, GitHub sign-in and outage behavior.

## Product Principles

1. **Health first.** The first question on any visit is "is cargo safe right now?", and the answer must be visible without digging.
2. **Make ownership legible.** Wherever a crate appears, show which source owns it and why. The precedence order is the product's core idea.
3. **Fail-closed is visible.** Degraded states (upstream down, stale cache, outage read-only role) are stated plainly, never hidden or styled as normal.
4. **Occasional visits, zero relearning.** The owner comes back after weeks away, so navigation and controls must stay predictable and self-explanatory.
5. **Read-only is a full experience.** Members see everything they're allowed to, with no dead admin affordances.
