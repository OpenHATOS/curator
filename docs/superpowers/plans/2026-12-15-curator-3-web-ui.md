# Curator Plan 3: Web UI Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. For visual design decisions within Nuxt UI, also load the `impeccable` skill.

**Goal:** An admin web UI for curator, built as a static Nuxt SPA. `curator-server` serves the built files, and they ship in the same container image as the server.

**Architecture:** The app lives in `web/` and is built with `nuxt generate` and `ssr: false`. It authenticates with the server's session cookie. The admin API types are generated from `/api/openapi.json` with `openapi-typescript`, so the UI and the server cannot drift apart. In development, `nuxt dev` proxies `/api` and `/r` to `http://127.0.0.1:8080`.

**Tech Stack:**
- Nuxt 4 and Nuxt UI (current major versions), TypeScript in strict mode, npm.
- `openapi-typescript` for generating the API types.
- `@vueuse/integrations` with `sortablejs` for drag-and-drop.
- Vitest with `@nuxt/test-utils` for component tests, and Playwright for the smoke test.

**Spec:** `docs/superpowers/specs/2026-12-15-curator-cargo-registry-design.md`, section "Web UI pages". **Prerequisite:** Plan 1 is complete. Plan 2 is not required.

## Global Constraints

- Everything in Plan 1's Global Constraints applies.
- Node 26.x is installed, and the package manager is npm. Commit `package-lock.json`.
- `nuxt.config.ts` sets `ssr: false`. The output of `nuxt generate` is copied into the Docker image at `/app/ui`, where the server's `CURATOR_STATIC_DIR` points.
- Every API call goes through one composable, `useApi()`, with `credentials: 'include'`.
  - A 401 response redirects to `/login?next=<path>`.
  - Error toasts show the server's `errors[].detail` text verbatim.
- No SSR, no Node runtime in production, and no third-party analytics or CDN assets.

## Review Focus

1. **Session expiry mid-use.** Any API call that returns 401 redirects to `/login` and then returns the user to the page they were on. A blank page or an endless spinner is a failure. Test: Task 1 (`redirects_to_login_on_401`).
2. **Precedence reorder saved while another tab changed the order.** "Save" sends the full list, so the last write wins. The page reloads the members after saving and shows the server's resulting order, not the local copy. Test: Task 3 (`reloads_members_after_save`).
3. **Remote ranked above local.** The warning banner from the spec must appear as soon as the user drops a remote above a local member, before they save. Test: Task 3 (`warns_remote_above_local_before_save`).
4. **Destructive actions** (delete version, release name, delete repo, revoke token). Each needs a confirm modal in which the user types the crate or repo name, and nothing happens on cancel. Test: Task 4 (`release_name_requires_typed_confirmation`).
5. **Drag-and-drop not usable by keyboard or touch.** Every member row also has "move up" and "move down" buttons with accessible labels. Test: Task 3 (`keyboard_reorder_buttons`).

---

### Task 1: Nuxt scaffold, API types, auth, layout

**Files:**
- Create `web/` with `npm create nuxt@latest web -- --template minimal`, then add `@nuxt/ui`.
- `web/nuxt.config.ts`: `ssr: false`, the `@nuxt/ui` module, and `nitro.devProxy` for `/api` and `/r` pointing at `http://127.0.0.1:8080`.
- `web/package.json` scripts:
  - `gen:api`: `openapi-typescript http://127.0.0.1:8080/api/openapi.json -o app/types/api.d.ts`
  - `test`: `vitest run`
  - `typecheck`: `nuxi typecheck`
  - `lint`: `eslint .`
- `web/app/types/api.d.ts`: generated and committed.
- `web/app/composables/useApi.ts`
- `web/app/middleware/auth.global.ts`
- `web/app/pages/login.vue`
- `web/app/layouts/default.vue`: a sidebar linking Dashboard, Repositories, Crates, Tokens, Settings, Setup and Audit, plus the logged-in user and a Logout button.
- `web/app/app.vue`
- Tests: `web/tests/useApi.test.ts` and `web/tests/login.test.ts`
- Modify the root `justfile`, adding the recipes `web` (`cd web && npm run dev`), `build-ui` (`cd web && npm ci && npm run generate`), `gen-api`, and `web-test`.
- Modify `.gitignore` if the Nuxt template adds folders that aren't already ignored.

**Interfaces:**
- Produces:
  - `useApi()` returns `{ get<T>(path), post<T>(path, body), put<T>(path, body), patch<T>(path, body), del<T>(path) }`. Each wraps `$fetch` with base `''`.
    - On `FetchError` with status 401, it navigates to `/login?next=<current path>` and throws.
    - On any other error, it throws an `ApiError { status: number; detail: string }`, where `detail` is the joined `errors[].detail`.
  - `useToastError()` shows an `ApiError` in a Nuxt UI toast.
  - Types are imported as `components['schemas']['Repo']` from `~/types/api`. Add a `web/app/types/index.ts` that re-exports friendly aliases: `Repo`, `CrateDetail`, `ResolveResult`, and so on.
  - The auth middleware calls `GET /api/v1/auth/me` once and caches the result in `useState('me')`. On 401, it redirects every page except `/login`.

- [ ] **Step 1: Write the failing tests.** Use Vitest with `registerEndpoint` from `@nuxt/test-utils/runtime`.
  - `redirects_to_login_on_401`: `useApi().get('/api/v1/admin/repos')` against an endpoint that returns 401 calls `navigateTo('/login?next=…')`.
  - `api_error_detail`: a 409 response with `{"errors":[{"detail":"x"}]}` throws `ApiError { status: 409, detail: 'x' }`.
  - `login_submits_and_redirects_to_next`.
- [ ] **Step 2:** Run `cd web && npm test`. Expected: FAIL.
- [ ] **Step 3:** Implement the scaffold. With `just db-up && just server` running, run `npm run gen:api` to produce the types.
- [ ] **Step 4:** Run `npm test && npm run typecheck`. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(web): nuxt scaffold, api client, login`.

---

### Task 2: Dashboard and repositories

**Files:**
- `web/app/pages/index.vue` (dashboard)
- `web/app/pages/repos/index.vue`
- `web/app/pages/repos/new.vue`
- `web/app/pages/repos/[name]/index.vue`: dispatches on kind. Virtual repos render the component from Task 3.
- `web/app/components/RepoForm.vue`
- Tests: `web/tests/RepoForm.test.ts`

**Interfaces:**
- Consumes these admin routes from Plan 1 Task 12: `GET/POST /repos`, `GET/PATCH/DELETE /repos/{name}`, `GET /stats`, `GET /audit?per_page=10`.
- `RepoForm` takes the props `{ mode: 'create' | 'edit', initial?: Repo }` and emits `submit(CreateRepo | UpdateRepo)`.
  - The fields shown depend on the kind:
    - **Remote:** upstream URL (default `https://index.crates.io/`), metadata TTL (default 600), negative TTL (default 300), "mirror upstream yanks" (default on).
    - **Local:** no extra fields.
    - **Virtual:** members are edited later on the detail page.
  - The name is validated client-side with `^[a-z0-9][a-z0-9-]{0,62}$`. The kind can't be changed in edit mode.
- The dashboard shows these cards:
  - Repositories, crates, versions, and cached blob size (human-readable).
  - Upstream health: each remote with a green or red dot, its last error, and when it was last checked.
  - The last 10 audit entries.

- [ ] **Step 1: Write the failing tests:**
  - `remote_fields_only_for_remote_kind`
  - `rejects_invalid_name`: entering `Bad_Name` shows an error and doesn't emit `submit`.
  - `emits_create_payload_with_defaults`: creating a remote with all defaults emits `{name, kind:'remote', remote:{upstream_index_url:'https://index.crates.io/', metadata_ttl_secs:600, negative_ttl_secs:300, mirror_upstream_yanks:true}}`.
- [ ] **Step 2:** Run `npm test`. Expected: FAIL.
- [ ] **Step 3:** Implement the pages and the form.
- [ ] **Step 4:** Run `npm test && npm run typecheck`. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(web): dashboard and repository management`.

---

### Task 3: Virtual repository precedence editor and resolution explainer

**Files:**
- `web/app/components/MemberOrder.vue`
- `web/app/components/ResolveExplainer.vue`
- `web/app/pages/repos/[name]/index.vue` (virtual branch)
- Tests: `web/tests/MemberOrder.test.ts` and `web/tests/ResolveExplainer.test.ts`

**Interfaces:**
- `MemberOrder` takes the props `{ repo: Repo, allRepos: Repo[] }`.
  - It keeps a local `order: string[]` and implements drag-and-drop with `useSortable`.
  - Each row has the buttons `aria-label="Move <name> up"` and `aria-label="Move <name> down"`.
  - An "Add member" select offers the non-virtual repos that aren't already members, and each row has a remove button.
  - A computed `remoteAboveLocal: [remote: string, local: string][]` drives a warning banner with the text: *"Remote "<r>" ranks above local "<l>". If someone publishes one of your private crate names to "<r>", that name will be served from "<r>"."*
  - "Save" is enabled only when the order differs from the server's. It calls `PUT /repos/{name}/members` and then re-fetches `GET /repos/{name}`, and it emits `saved(Repo)`.
  - "Reset" restores the server's order.
- A publish target select lists the local members plus "None". Changing it calls `PATCH /repos/{name}`.
- `ResolveExplainer` takes the props `{ virtualRepo: string }`.
  - It has a crate name input that calls `GET /resolve/{virtual}/{crate}`.
  - It shows the members in order, each with a state badge: owns (green), absent (gray), unavailable (red), or not checked.
  - A headline reads `Served from <owner>`, `Fails closed at <member>`, or `Not found`.
  - A notice appears when `multiple_members_have_name` is true.

- [ ] **Step 1: Write the failing tests:**
  - `warns_remote_above_local_before_save`: with members `[private, crates-io]`, clicking "Move crates-io up" makes the banner appear, and no request has been sent yet.
  - `keyboard_reorder_buttons`: the move buttons change `order`. "Move up" on the first row is disabled.
  - `save_sends_full_order`: the PUT body is `{members:['crates-io','private']}`.
  - `reloads_members_after_save`: the mock GET returns a different order than what was saved, and the component shows the server's order.
  - `explainer_shows_fail_closed`: a mock `ResolveResult` with `fail_closed: true` renders `Fails closed at crates-io`.
- [ ] **Step 2:** Run `npm test`. Expected: FAIL.
- [ ] **Step 3:** Implement the two components and the page branch.
- [ ] **Step 4:** Run `npm test && npm run typecheck`. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(web): precedence editor and resolution explainer`.

---

### Task 4: Crate browser and crate page

**Files:**
- `web/app/pages/crates/index.vue`
- `web/app/pages/crates/[repo]/[name].vue`
- `web/app/components/ConfirmTyped.vue`
- Tests: `web/tests/CratePage.test.ts` and `web/tests/ConfirmTyped.test.ts`

**Interfaces:**
- The crate browser has a search box (debounced 300 ms), a repo filter, and a paged table: repo, name, latest, versions. It calls `GET /crates`.
- The crate page calls `GET /repos/{repo}/crates/{name}` and shows a table of versions with these columns:
  - version
  - yanked: a badge that reads "yanked (override)" when `yank_override` is not null, otherwise "yanked" or "upstream yanked"
  - cached: yes or no
  - cksum: shortened, with a copy button
  - fetched/published date
- Actions depend on the repo's kind:
  - **Remote:** the yank override menu offers "force yanked", "force available", and "follow upstream", sending `true`, `false`, and `null` respectively.
  - **Local:** "Delete version" and "Release name".
- A tombstone, meaning `tombstone: true` with zero versions, shows: *"This name is reserved by <repo> with no versions. Release the name to let lower-precedence repositories serve it."*
- `ConfirmTyped` takes the props `{ title, message, expected: string }` and emits `confirm`. The confirm button is enabled only when the typed text equals `expected` exactly.

- [ ] **Step 1: Write the failing tests:**
  - `release_name_requires_typed_confirmation`: no DELETE is sent until the user types the crate name, and cancelling sends nothing.
  - `remote_shows_override_menu_not_delete`
  - `override_follow_upstream_sends_null`
  - `tombstone_notice`
- [ ] **Step 2:** Run `npm test`. Expected: FAIL.
- [ ] **Step 3:** Implement the pages and `ConfirmTyped`.
- [ ] **Step 4:** Run `npm test && npm run typecheck`. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(web): crate browser and version actions`.

---

### Task 5: Tokens, settings, setup and audit pages

**Files:**
- `web/app/pages/tokens.vue`
- `web/app/pages/settings.vue`
- `web/app/pages/setup.vue`
- `web/app/pages/audit.vue`
- `web/app/utils/cargoSnippet.ts`
- Tests: `web/tests/cargoSnippet.test.ts` and `web/tests/tokens.test.ts`

**Interfaces:**
- **Tokens page:** a list with name, scopes, created, last used, expires, and Revoke (`ConfirmTyped`). A create modal takes a name, a scope select (read, publish, or admin), and an optional expiry date. The token appears exactly once with a copy button and the note *"This token won't be shown again."*
- **Settings page:** the public URL (http or https, validated client-side) and a "Require a token to read" switch, saved with `PUT /settings`. When the read switch is off, a warning reads: *"Anyone who can reach this server can read private crates."*
- **`cargoSnippet`:** `buildCargoSnippet({ base: string, virtualRepo: string, registryName: string }) => { config: string, login: string, notes: string[] }`.
  - The config text must match the spec's client setup block, with the URL `sparse+${base}/r/${virtualRepo}/index/`.
  - `login` is `cargo login --registry ${registryName} <token>`.
  - `notes` contains the `--registry` note and the cargo ≥ 1.74 note.
- **Setup page:** select a virtual repo (default `rust`) and a registry name (default `curator`). The base URL comes from settings `public_url`, else `window.location.origin`. It shows the code blocks with copy buttons and a link to create a `read` token for CI.
- **Audit page:** a paged table with an action filter. Expanding a row shows its `details` as JSON.

- [ ] **Step 1: Write the failing tests:**
  - `snippet_matches_spec`: base `https://c.example` gives config text containing `index = "sparse+https://c.example/r/rust/index/"`, `credential-provider = ["cargo:token"]`, `[source.crates-io]`, and `replace-with = "curator"`.
  - `snippet_strips_trailing_slash`: base `https://c.example/` produces no `//r/`.
  - `token_shown_once`: after the create modal closes, the token text is no longer in the DOM.
- [ ] **Step 2:** Run `npm test`. Expected: FAIL.
- [ ] **Step 3:** Implement the four pages and `cargoSnippet`.
- [ ] **Step 4:** Run `npm test && npm run typecheck`. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(web): tokens, settings, setup and audit pages`.

---

### Task 6: Packaging and smoke test

**Files:**
- Modify `Dockerfile`: replace Plan 1's placeholder `ui` stage with `FROM node:26-slim AS ui`, which runs `npm ci` and `npm run generate` in `/web` and copies `.output/public` to `/dist`.
- Create `web/playwright.config.ts` and `web/e2e/smoke.spec.ts`.
- Modify `justfile`: add the recipe `web-e2e`, which builds the UI, starts the server with `CURATOR_STATIC_DIR=web/.output/public` and `CURATOR_ADMIN_PASSWORD=e2e` against a fresh `curator_web_e2e` database, runs `npx playwright test`, and then tears everything down.
- Modify `README.md`: add a "Web UI" section covering `just web` for development, `just build-ui`, and where the admin password comes from.

**Smoke test** (`smoke.spec.ts`, Chromium only). Log in as `admin` with password `e2e`, then:
- The dashboard shows 3 repositories.
- Open `rust` and click "Move crates-io up". The warning banner appears.
- Save. After a reload, the order is `crates-io, private`.
- Move `private` back up and save.
- Go to Setup. The page contains `replace-with = "curator"`.
- Log out. Visiting `/repos` redirects to `/login`.

- [ ] **Step 1:** Write `smoke.spec.ts` and run `just web-e2e`. Expected: the test fails if any wiring is missing. Fix each gap; when it's a component bug, write a failing Vitest test first.
- [ ] **Step 2:** Run `just web-e2e` again. Expected: PASS.
- [ ] **Step 3:** Run `podman build -t curator:dev .` and then `podman run --rm --network host -e CURATOR_DATABASE_URL=$DATABASE_URL -e CURATOR_ADMIN_PASSWORD=x curator:dev`. Check in a browser that `http://127.0.0.1:8080/` serves the login page and that logging in works.
- [ ] **Step 4:** Run `just lint && just test && (cd web && npm test && npm run typecheck)`. Expected: everything passes.
- [ ] **Step 5:** Commit with message `feat(web): container packaging and smoke test`.
