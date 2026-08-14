// UI-1b: dev-mode config, overridable via Vite env vars (`.env.development`).
// Defaults match `docker-compose.yml`'s real dev Keycloak and the
// `platform-web` client `keycloak/realm-export.json` registers (UI-1a).
export const config = {
  // 127.0.0.1, not localhost, in both fallbacks below -- see
  // `.env.development`'s own comment: `apps/server`'s JWT verification
  // checks the token's `iss` claim for an exact string match against its
  // own `127.0.0.1`-based default, and Keycloak stamps `iss` from
  // whichever literal host issued the auth request.
  apiBaseUrl: import.meta.env.VITE_API_BASE_URL ?? "http://127.0.0.1:8080",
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
