// UI-1b: real Authorization Code + PKCE flow against the real dev
// Keycloak (`platform-web`, `keycloak/realm-export.json`). Hand-rolled
// rather than pulling in an OIDC client library — the flow is small
// enough to keep fully transparent for this first slice, and every step
// here was validated by hand against the real running Keycloak (a curl
// simulation of this exact sequence) before being written into the app,
// same "verify against the real service before trusting it" discipline
// the backend side of this project already follows throughout.
//
// Tokens live in `sessionStorage`, not `localStorage`: cleared when the
// tab closes, never persisted across browser restarts — a reasonable,
// real default for a dev-mode SPA, not a production hardening pass
// (a production deployment would want a stronger token-handling story,
// e.g. a BFF pattern keeping tokens off the browser entirely; named here
// as real, deliberately deferred scope, not silently assumed sufficient
// forever).

import { config } from "./config";

const SESSION_KEYS = {
  codeVerifier: "pkce_code_verifier",
  state: "pkce_state",
  accessToken: "access_token",
  accessTokenExpiresAt: "access_token_expires_at",
} as const;

function base64UrlEncode(bytes: Uint8Array): string {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function randomUrlSafeString(byteLength: number): string {
  const bytes = new Uint8Array(byteLength);
  crypto.getRandomValues(bytes);
  return base64UrlEncode(bytes);
}

async function sha256(input: string): Promise<Uint8Array> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(input));
  return new Uint8Array(digest);
}

/// Real Docker Hub feedback: `crypto.subtle` only exists in a secure
/// context (HTTPS, or `localhost`/`127.0.0.1`) -- the browser doesn't
/// polyfill or warn, it just leaves `crypto.subtle` `undefined`. Without
/// this check, `sha256` above throws a bare
/// `TypeError: Cannot read properties of undefined (reading 'digest')`
/// deep in the PKCE flow, visible only in the devtools console; the
/// user just sees the "Sign in" button do nothing. Checked once, up
/// front in `login()`, so the real cause surfaces as an actual message
/// in the UI (`App.tsx`'s existing sign-in-error `Alert`) instead.
function assertSecureContextForLogin(): void {
  if (typeof crypto === "undefined" || typeof crypto.subtle === "undefined") {
    throw new Error(
      "Sign-in needs a secure context (HTTPS, or http://localhost / http://127.0.0.1) — " +
        `the browser doesn't expose the Web Crypto API PKCE needs on ${window.location.origin}. ` +
        "Access this app via HTTPS or localhost/127.0.0.1 instead.",
    );
  }
}

/// Kicks off the real Authorization Code + PKCE flow: stashes a fresh
/// verifier/state pair in `sessionStorage`, then navigates the browser
/// to Keycloak's own real `/auth` endpoint. There is no return value —
/// the next thing that runs in this app is `handleCallback`, after
/// Keycloak redirects back with `?code=&state=`.
export async function login(): Promise<void> {
  assertSecureContextForLogin();
  const codeVerifier = randomUrlSafeString(64);
  const state = randomUrlSafeString(16);
  const codeChallenge = base64UrlEncode(await sha256(codeVerifier));

  sessionStorage.setItem(SESSION_KEYS.codeVerifier, codeVerifier);
  sessionStorage.setItem(SESSION_KEYS.state, state);

  const params = new URLSearchParams({
    client_id: config.keycloakClientId,
    response_type: "code",
    redirect_uri: config.redirectUri,
    scope: "openid",
    code_challenge: codeChallenge,
    code_challenge_method: "S256",
    state,
  });
  window.location.assign(`${config.keycloakIssuer}/protocol/openid-connect/auth?${params.toString()}`);
}

export function isCallback(): boolean {
  const params = new URLSearchParams(window.location.search);
  return params.has("code") && params.has("state");
}

/// The other half of `login`: exchanges the real authorization code
/// Keycloak just redirected back with for a real access token, using the
/// PKCE verifier stashed before the redirect (never sent over the wire
/// until this exact step — the whole point of PKCE). `state` is checked
/// against what was stashed before ever trusting `code`, the standard
/// CSRF defense for this flow.
export async function handleCallback(): Promise<void> {
  const params = new URLSearchParams(window.location.search);
  const code = params.get("code");
  const state = params.get("state");
  const expectedState = sessionStorage.getItem(SESSION_KEYS.state);
  const codeVerifier = sessionStorage.getItem(SESSION_KEYS.codeVerifier);
  sessionStorage.removeItem(SESSION_KEYS.state);
  sessionStorage.removeItem(SESSION_KEYS.codeVerifier);

  if (!code || !state || !expectedState || state !== expectedState || !codeVerifier) {
    throw new Error("invalid OAuth callback (missing code, or state does not match)");
  }

  const body = new URLSearchParams({
    grant_type: "authorization_code",
    code,
    redirect_uri: config.redirectUri,
    client_id: config.keycloakClientId,
    code_verifier: codeVerifier,
  });
  const response = await fetch(`${config.keycloakIssuer}/protocol/openid-connect/token`, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: body.toString(),
  });
  if (!response.ok) {
    throw new Error(`token exchange failed: HTTP ${response.status}`);
  }
  const tokenResponse = (await response.json()) as { access_token: string; expires_in: number };
  sessionStorage.setItem(SESSION_KEYS.accessToken, tokenResponse.access_token);
  sessionStorage.setItem(
    SESSION_KEYS.accessTokenExpiresAt,
    String(Date.now() + tokenResponse.expires_in * 1000),
  );

  // Scrub `code`/`state` out of the visible URL/browser history now that
  // they've been consumed -- an authorization code is single-use, and
  // leaving it in the address bar (or a bookmark, or browser history)
  // invites confusion at best.
  window.history.replaceState({}, "", window.location.pathname);
}

export function getAccessToken(): string | null {
  return sessionStorage.getItem(SESSION_KEYS.accessToken);
}

export function isAuthenticated(): boolean {
  const expiresAt = sessionStorage.getItem(SESSION_KEYS.accessTokenExpiresAt);
  return getAccessToken() !== null && expiresAt !== null && Date.now() < Number(expiresAt);
}

export function logout(): void {
  sessionStorage.removeItem(SESSION_KEYS.accessToken);
  sessionStorage.removeItem(SESSION_KEYS.accessTokenExpiresAt);
}
