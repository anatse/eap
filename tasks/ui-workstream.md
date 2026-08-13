# UI Workstream — Web UI

**Goal:** A credible GitHub/GitLab-class UI, per `DELIVERY_PLAN.md`'s own framing: "~30–40% of total product effort... under-scoping it back into 'a minimal UI' is the single most likely way this schedule silently slips." Runs continuously against the real backend, never a mock — each increment demoed end-to-end against the real REST API.

**Why this file exists now, not at Phase 0:** `DELIVERY_PLAN.md` scoped this to start in Phase 0 and run alongside every backend phase. It didn't — every session through Phase 3 was backend-only. Picked up now, after Phase 3's own exit criteria are met, rather than retroactively pretending it ran continuously. The backend surface UI-1 needs (below) already exists almost entirely; what's missing is real, scoped gaps, not a redesign.

**Entry check (done before committing to task shape, same discipline every prior phase file used):** surveyed the real `apps/server` route table (`apps/server/src/main.rs::build_app()`) against what UI-1's own DoD needs. Findings:
- Auth is Bearer-JWT-ready today, zero backend changes — `authn::authenticate` already accepts `Authorization: Bearer <jwt>` against Keycloak-issued tokens.
- **No `GET /repos` (list) endpoint exists** — `repos.rs` only has `create_repo`/`fork_repo` (both `POST`). A repo-browse UI has nothing to call yet.
- **No tree/blob browse REST route** — `GitBackend::read_blob_at_path` exists (P2-5, used internally for CODEOWNERS resolution) but nothing wires it to HTTP; there is **no tree-listing primitive at all** in `GitBackend` (no `list_tree`/directory enumeration — only `list_refs`, `diff_tree`, `commit_log`, `read_blob_at_path`).
- **No CORS layer** on `apps/server`'s router — a browser SPA on a different origin (e.g. a Vite dev server) will be blocked outright until one is added.
- **No public Keycloak client** — the only client (`platform-server`) is confidential, `client_credentials`-only, no redirect URIs. A browser SPA needs a public client doing Authorization Code + PKCE.

**Stack choice, checked before committing (same "decide when reached" discipline P1-10/P2-11/P2-12/P3-4 already established):** React + TypeScript + Vite. `ARCHITECTURE.md`'s own C4 diagram already commits to "TypeScript SPA" (`Container(webui, "Web UI", "TypeScript SPA", ...)`) — React is the concrete framework choice within that, picked for the same reason Phase 0 picked the `git` binary over gitoxide for launch transport: zero research risk, the dominant, best-supported choice for this exact application shape (huge ecosystem of code-review/diff/syntax-highlighting components an enterprise dev-tooling UI needs), not a novel bet. Vite for the dev server/bundler (fast HMR, trivial proxy-to-backend config for local dev, first-class TS support) over CRA (unmaintained) or a heavier meta-framework (Next.js's own SSR/routing machinery buys nothing here — this SPA talks to one REST API, no server-rendering need). Playwright for e2e (drives a real browser against the real dev server + real backend, matching this whole project's "never a mock" discipline) over Cypress (Playwright's multi-browser support and first-class TS API are the deciding factors, not a deep either-way call).

**Visual/component stack, decided with the user directly (2026-08-13, after UI-1b's own zero-styling pass looked exactly as bare as intended and the user reasonably asked what the real plan was):** Tailwind CSS v4 + shadcn/ui (Radix primitives, the "Nova" preset — Geist font, neutral palette, Lucide icons), confirmed by the user over Ant Design/MUI/Chakra/Mantine. Picked for matching this workstream's own "GitHub/GitLab/Linear-class dev tool," not "generic enterprise admin panel," ambition, and because shadcn/ui's own model (component *source* copied into this repo, not an opaque installed package) keeps every component fully editable as this UI grows through UI-2 onward. See `ui-workstream-context.md`'s own entry for a real shadcn CLI quirk found along the way (writes generated files to a stray `web/@/...` directory instead of resolving to `web/src/...`) and the workaround.

**Where it lives:** a new top-level `web/` directory, sibling to `apps/`/`crates/` — **not** inside `apps/` (that directory is the Cargo workspace's own `apps/*` member list; a TypeScript project isn't a Cargo crate and doesn't belong there just because it's "an app").

**Status legend:** `TODO` → `DOING` → `TESTING` → `TESTED` → `DONE` · `BLOCKED`
**Context & decisions:** kept separately in [`ui-workstream-context.md`](./ui-workstream-context.md).
**Maps to `DELIVERY_PLAN.md`:** the `[UI-n]` tag on each row is the DELIVERY_PLAN task this slice implements — carried through 1:1 (already task-sized, no re-slicing needed), with `UI-1` further decomposed below since even DELIVERY_PLAN's own **L** sizing (1–3 person-weeks) is too large for one session.

---

## Tasks

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| UI-1 | App shell, auth, repo browse `[UI-1]` | DOING | Login (dev auth → Keycloak), repo list, file tree, blob view with syntax highlighting; e2e test against the real REST API. See sub-decomposition below. |
| UI-2 | Commit history, blame, branch/tag views `[UI-2]` | TODO | History pagination, blame view, ref switcher; performance acceptable on a large-history repo. |
| UI-3 | Org/admin console `[UI-3]` | TODO | Admins manage the org tree, role bindings, and protection rules entirely from the UI. |
| UI-4 | Diff & review UI `[UI-4]` | TODO | Full MR review flow — diff, inline comments, approve/request-changes, check-run status — driven end-to-end in a demo. |
| UI-5 | Check-run / CI status surfacing `[UI-5]` | TODO | Failed check `details_json` + file/line annotations render inline on the diff. |
| UI-6 | Search UI, mirror status, admin dashboards `[UI-6]` | TODO | Code search results, mirror sync status, node/health dashboards. |

### UI-1 sub-decomposition (session-sized slices)

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| UI-1a | Backend groundwork | DONE | `GitBackend::list_tree` (new trait method + real `gix` impl + 4 tests); `GET /repos` (list, casbin-filtered per repo — the second real adopter of P3-5's `search_api` own "ACL-filter at the query boundary" shape); `GET /repos/{id}/tree`, `GET /repos/{id}/blob` (wire the above + the existing `read_blob_at_path` to HTTP, both `Action::Read`-gated, `ref` optional and defaulting to the real resolved default branch); a permissive dev-only `CorsLayer`; a public `platform-web` Keycloak client (PKCE, `http://localhost:5173` redirect/origin, same `platform-api-audience` scope `platform-server` already uses) — verified for real against a recreated Keycloak container (a real `/auth?client_id=platform-web&...` request returns Keycloak's own real login page, not an `invalid_client` error). Along the way, found and fixed a real pre-existing gap: P3-4's `GET /cluster/nodes` and P3-5's `GET /search/commits` had their own dedicated 401 tests but were never added to `GATED_ROUTES`/`openapi.yaml`, the two shared completeness checks every other route goes through — closed for both, not just the new UI-1a routes. |
| UI-1b | Frontend scaffold + login | DONE | `web/` scaffolded (Vite + React 19 + TS, `npm create vite@latest -- --template react-ts`). A real, hand-rolled Authorization Code + PKCE flow (`src/auth.ts`) against the real dev Keycloak — no OIDC client library, small enough to keep fully transparent for this slice. A real `demo` Keycloak user added (password auth, `realm-export.json`) since none existed anywhere in this project before (every prior fixture used a PAT or the `platform-server` service-account client). Verified with a real headless-Chromium Playwright script driving the actual browser through login → redirect → `GET /repos` with the real token → 23 real repositories rendered, zero console/UI errors. Found and fixed two real, non-obvious Keycloak gotchas along the way — see `ui-workstream-context.md`'s own entry: a hand-authored `realm-export.json` is missing Keycloak's built-in `basic` scope (whose `oidc-sub-mapper` is what puts `sub` in the access token at all), and a `localhost` vs `127.0.0.1` mismatch between the dev server and `apps/server`'s own JWT issuer check produced a real 401 on the very first authenticated call. |
| UI-1c | Repo browse UI + e2e test | TODO | Repo list, file tree (click-to-expand directories), blob view with syntax highlighting; a real Playwright test (formalizing UI-1b's own throwaway verification script) drives a real browser against the real dev server + real backend, login through repo-content-visible. |

**Ordering:** UI-1a → UI-1b → UI-1c, strictly sequential (each is a real dependency of the next: the frontend can't authenticate without the Keycloak client UI-1a adds, and can't browse without the routes UI-1a adds).
