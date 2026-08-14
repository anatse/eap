import { defineConfig, devices } from "@playwright/test";

// UI-1c: real browser e2e, against the real dev stack -- assumes
// `podman compose up -d` (Postgres/Redpanda/Keycloak) and the real
// `apps/server` binary are already running, the same "demo scripts
// don't bring up the stack themselves" convention `demo/run-demo.sh`
// already established. `webServer` only manages the Vite dev server
// itself (the one thing this directory owns).
//
// UI-7: HTTPS, not plain HTTP -- the dev stack now runs with
// `APP_TLS_ENABLED=true`/`VITE_DEV_HTTPS=true` (see `vite.config.ts`'s
// own doc), so the suite has to match. `ignoreHTTPSErrors: true` is the
// automated equivalent of a real user clicking through the self-signed
// cert's browser warning (`server_tls.rs`'s own doc: a one-time trust
// warning is expected here, not a bug to route around). The Node-side
// half of this (every `fetch()` a fixture/spec makes directly, outside
// the browser) is handled in `e2e/fixtures.ts` instead -- Playwright's
// own `ignoreHTTPSErrors` only covers the browser context, not this
// config file's or a spec's own Node-level requests.
export default defineConfig({
  testDir: "./e2e",
  fullyParallel: false,
  retries: 0,
  reporter: "list",
  use: {
    // 127.0.0.1, not Playwright's own `localhost` default -- must match
    // the `platform-web` Keycloak client's own registered origin and
    // `apps/server`'s `iss` check. See `vite.config.ts`'s own comment
    // for the full reasoning (this is the same constraint, reused).
    baseURL: "https://127.0.0.1:5173",
    ignoreHTTPSErrors: true,
    trace: "retain-on-failure",
  },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] } },
    { name: "firefox", use: { ...devices["Desktop Firefox"] } },
  ],
  webServer: {
    // Only used if nothing is already listening on `url` below
    // (`reuseExistingServer`) -- the normal case is the dev server this
    // repo's own workflow already has running, but this keeps a
    // from-scratch `npx playwright test` working too.
    command: "npm run dev",
    env: { VITE_DEV_HTTPS: "true", VITE_API_BASE_URL: "https://127.0.0.1:8080" },
    url: "https://127.0.0.1:5173",
    ignoreHTTPSErrors: true,
    reuseExistingServer: true,
  },
});
