// SPA runtime config (iam-proxy shape, REQ-AUTH-001). Everything is
// same-origin behind the iam-proxy web layer: `/api/*` (Bearer injected by
// the proxy) and `/oauth2/*` (sign-in/out). Empty prefixes mean "this same
// origin" -- the normal case once the SPA is served by the web layer.
// Overridable via Vite env vars (`.env.development`) for setups where the
// SPA is served elsewhere (e.g. Vite dev server on its own port).
export const config = {
  /// Prefix for backend API calls; a path is appended after `/api`.
  apiBaseUrl: import.meta.env.VITE_API_BASE_URL ?? "",
  /// Origin of the iam-proxy web layer (sign-in/out endpoints).
  authBaseUrl: import.meta.env.VITE_AUTH_BASE_URL ?? "",
  /// `AppConfig::ssh_bind_addr`'s host:port (P3-6) -- the backend has no API
  /// exposing this (deployment config, not application state), so the
  /// frontend carries its own copy.
  sshCloneHost: import.meta.env.VITE_SSH_CLONE_HOST ?? "127.0.0.1:2233",
};

interface RuntimeConfig {
  apiBaseUrl?: string;
  authBaseUrl?: string;
  sshCloneHost?: string;
}

/// Runtime override for the packaged image: `web/docker-entrypoint.sh`
/// generates `/config.json` from container env vars at *start* (Vite has no
/// runtime env-injection for a static build). Every consumer reads
/// `config.<field>` lazily at call time, so mutating the shared object here
/// is safe as long as this resolves before the app renders (`main.tsx`
/// awaits it). A plain `npm run dev` serves no `/config.json` -- the fetch
/// 404s and the defaults above stand.
export async function loadRuntimeConfig(): Promise<void> {
  try {
    const response = await fetch("/config.json", { cache: "no-store" });
    if (!response.ok) return;
    const runtime = (await response.json()) as RuntimeConfig;
    if (runtime.apiBaseUrl !== undefined) config.apiBaseUrl = runtime.apiBaseUrl;
    if (runtime.authBaseUrl !== undefined) config.authBaseUrl = runtime.authBaseUrl;
    if (runtime.sshCloneHost) config.sshCloneHost = runtime.sshCloneHost;
  } catch {
    // No /config.json (local dev), or a real network hiccup -- never block
    // the app from rendering over this.
  }
}
