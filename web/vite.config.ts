import { defineConfig, loadEnv } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'
import path from 'node:path'
import fs from 'node:fs'
import { execFileSync } from 'node:child_process'

// Self-signed dev cert for the Vite dev server, generated once (via the
// system `openssl` binary -- no new npm dependency) and reused across
// restarts, same "generate once, persist" reasoning `apps/server`'s own
// `server_tls.rs` already documents for the backend's identical dev-cert
// need. Lives outside `src/` (never bundled) and is covered by the root
// `.gitignore`'s existing `*.pem` rule -- never committed.
const certDir = path.resolve(import.meta.dirname, '.dev-tls')
const certPath = path.join(certDir, 'cert.pem')
const keyPath = path.join(certDir, 'key.pem')

function ensureDevCert(): { cert: Buffer; key: Buffer } {
  if (!fs.existsSync(certPath) || !fs.existsSync(keyPath)) {
    fs.mkdirSync(certDir, { recursive: true })
    execFileSync('openssl', [
      'req', '-x509', '-newkey', 'rsa:2048', '-nodes',
      '-keyout', keyPath, '-out', certPath, '-days', '825',
      '-subj', '/CN=Enterprise Git Platform (self-signed dev cert)',
      '-addext', 'subjectAltName=DNS:localhost,IP:127.0.0.1',
    ])
  }
  return { cert: fs.readFileSync(certPath), key: fs.readFileSync(keyPath) }
}

// https://vite.dev/config/
export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, process.cwd(), '')
  // Off by default, same reasoning `AppConfig::tls_enabled` documents on
  // the backend: every existing e2e spec/fixture in `web/e2e/` hardcodes
  // `http://127.0.0.1:...` literals, so switching this on unconditionally
  // would break the whole suite by default rather than only when someone
  // actually asks for HTTPS (`VITE_DEV_HTTPS=true`, e.g. via a
  // gitignored `.env.local` alongside a matching `https://` API base URL
  // and `APP_TLS_ENABLED=true` on the backend -- see `web/README.md`).
  const httpsEnabled = env.VITE_DEV_HTTPS === 'true'

  return {
    plugins: [react(), tailwindcss()],
    resolve: {
      // shadcn/ui's own generated components import via `@/lib/utils` etc.
      alias: { '@': path.resolve(import.meta.dirname, './src') },
    },
    optimizeDeps: {
      // mermaid loads each diagram implementation through a *dynamic*
      // import (`import("./flowDiagram-....js")`), and the dev-time dep
      // optimizer breaks exactly that path: it rewrites the lazy import
      // with a `?v=` hash its own `optimizedDepsMiddleware` then rejects
      // with `504 Outdated Optimize Dep`, so every diagram fails at
      // render time with "error loading dynamically imported module"
      // while the very same chunk serves fine without the query. Found
      // by following the real request chain from the served
      // `mermaid.js` to the exact URL it stamps into its own lazy
      // import, not guessed. Excluding mermaid keeps its own ESM
      // (and its lazy chunks) as ordinary source requests with no
      // optimizer hash to go stale. Dev-server only: `vite build` never
      // runs the optimizer, so production bundling is unaffected.
      exclude: ['mermaid'],
    },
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
      https: httpsEnabled ? ensureDevCert() : undefined,
    },
  }
})
