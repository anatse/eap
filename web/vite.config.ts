import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// https://vite.dev/config/
export default defineConfig({
  plugins: [react()],
  server: {
    // UI-1b: `127.0.0.1`, not Vite's own default (`localhost`, which
    // resolves to `::1` here and leaves the server unreachable at
    // `http://127.0.0.1:5173`) -- load-bearing, not cosmetic.
    // `apps/server`'s own JWT verification checks a token's `iss` claim
    // for an exact string match against its `127.0.0.1`-based default,
    // and Keycloak stamps `iss` from whichever literal host issued the
    // auth request -- so this app must be reachable (and therefore must
    // send Keycloak its `redirect_uri`) at the exact same `127.0.0.1`
    // address, or every real login gets a real 401 on its very first
    // authenticated API call. Found by hand, not assumed.
    host: '127.0.0.1',
  },
})
