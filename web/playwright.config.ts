import { defineConfig, devices } from "@playwright/test";

// UI-1c: real browser e2e, against the real dev stack -- assumes
// `podman compose up -d` (Postgres/Redpanda/Keycloak) and the real
// `apps/server` binary are already running, the same "demo scripts
// don't bring up the stack themselves" convention `demo/run-demo.sh`
// already established. `webServer` only manages the Vite dev server
// itself (the one thing this directory owns).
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
    baseURL: "http://127.0.0.1:5173",
    trace: "retain-on-failure",
  },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] } },
    { name: "firefox", use: { ...devices["Desktop Firefox"] } },
  ],
  webServer: {
    command: "npm run dev",
    url: "http://127.0.0.1:5173",
    reuseExistingServer: true,
  },
});
