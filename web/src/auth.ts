// iam-proxy auth (REQ-AUTH-001): the browser never sees or holds tokens.
// The whole OIDC flow lives server-side in the iam-proxy web layer:
//   /oauth2/start    -> begins the Keycloak Authorization Code + PKCE flow
//   /oauth2/sign_out -> clears the proxy session AND the Keycloak SSO
// Identity comes from the backend (`GET /me`, see api.ts) -- the SPA never
// decodes or stores any token. Replaces the old client-side PKCE flow that
// kept the access token in sessionStorage (the documented tech debt this
// change removes).

import { config } from "./config";

/// Navigates to the proxy's sign-in; `rd` returns the user to the page they
/// were on after the callback.
export function login(): void {
  const here = window.location.pathname + window.location.search;
  window.location.assign(`${config.authBaseUrl}/oauth2/start?rd=${encodeURIComponent(here || "/")}`);
}

/// Signs out: the proxy clears its session and, via backendLogoutURL, the
/// Keycloak SSO -- the next sign-in asks for credentials again.
export async function logout(): Promise<void> {
  await fetch(`${config.authBaseUrl}/oauth2/sign_out`, { method: "POST" }).catch(() => {
    // network hiccup must not strand the user in a signed-in-looking UI
  });
  window.location.assign(`${config.authBaseUrl}/oauth2/start?rd=%2F`);
}
