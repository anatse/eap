// UI-1b: dev-mode config, overridable via Vite env vars (`.env.development`).
// Defaults match `docker-compose.yml`'s real dev Keycloak and the
// `platform-web` client `keycloak/realm-export.json` registers (UI-1a).
export const config = {
  // 127.0.0.1, not localhost, in both fallbacks below -- see
  // `.env.development`'s own comment: `apps/server`'s JWT verification
  // checks the token's `iss` claim for an exact string match against its
  // own `127.0.0.1`-based default, and Keycloak stamps `iss` from
  // whichever literal host issued the auth request.
  // In the HTTPS dev stand, use Vite's same-origin `/api` proxy so the
  // browser never has to trust the backend's separate self-signed cert on
  // :8080. Plain HTTP keeps the historical direct local default.
  apiBaseUrl:
    import.meta.env.VITE_API_BASE_URL ??
    (window.location.protocol === "https:" ? "/api" : "http://127.0.0.1:8080"),
  keycloakIssuer:
    import.meta.env.VITE_KEYCLOAK_ISSUER ??
    "http://127.0.0.1:8081/realms/platform",
  keycloakClientId: import.meta.env.VITE_KEYCLOAK_CLIENT_ID ?? "platform-web",
  // `AppConfig::ssh_bind_addr`'s own host:port (P3-6) -- the backend has
  // no API exposing this (it's deployment config, not application
  // state), so the frontend needs its own copy, same as every other
  // `VITE_*` value in this file. `127.0.0.1:2233` matches
  // `AppConfig::default`'s own real default.
  sshCloneHost: import.meta.env.VITE_SSH_CLONE_HOST ?? "127.0.0.1:2233",
  // Must exactly match a `redirectUris`/`webOrigins` entry on the
  // `platform-web` Keycloak client -- also why this app must be loaded
  // via `http://127.0.0.1:5173`, not `http://localhost:5173`.
  redirectUri: `${window.location.origin}/`,
};

interface RuntimeConfig {
  apiBaseUrl?: string;
  keycloakIssuer?: string;
  keycloakClientId?: string;
  sshCloneHost?: string;
}

/// Real Docker Hub feedback: the `VITE_*` values above are compiled INTO
/// the static bundle at build time (Vite has no runtime env-injection
/// story for a plain static build) -- a self-hoster who only has the
/// published `:web` image (no source, so no rebuild) had no way to
/// point it at their own `apiBaseUrl`/`keycloakIssuer`/etc. at all.
///
/// `web/docker-entrypoint.sh` generates `/config.json` from real
/// container environment variables at container *start*, not build
/// time -- this fetches it and overrides the fields on the same
/// `config` object above, in place. Every real consumer (`auth.ts`,
/// `api.ts`, `lib/cloneUrl.ts`) reads `config.<field>` at call time, at
/// or after user interaction -- none of them destructure `config` at
/// module load -- so mutating the shared object here is safe as long as
/// this resolves before the app actually renders, which `main.tsx`
/// guarantees by awaiting it first.
///
/// A plain `npm run dev`/local `vite build` never serves a
/// `/config.json` at all -- the fetch 404s, this catches it, and the
/// `VITE_*`/hardcoded defaults above are left exactly as they were
/// before this existed.
export async function loadRuntimeConfig(): Promise<void> {
  try {
    const response = await fetch("/config.json", { cache: "no-store" });
    if (!response.ok) return;
    const runtime = (await response.json()) as RuntimeConfig;
    if (runtime.apiBaseUrl) config.apiBaseUrl = runtime.apiBaseUrl;
    if (runtime.keycloakIssuer) config.keycloakIssuer = runtime.keycloakIssuer;
    if (runtime.keycloakClientId) config.keycloakClientId = runtime.keycloakClientId;
    if (runtime.sshCloneHost) config.sshCloneHost = runtime.sshCloneHost;
  } catch {
    // No /config.json (local dev), or a real network hiccup -- never
    // block the app from rendering over this; the defaults above still
    // work for the most common case (127.0.0.1, this same host).
  }
}
