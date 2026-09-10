// Copies the user manual (docs/ru/manual/*.md, the single source of truth
// in git) into web/src/manual/ so Vite can bundle it into the SPA build.
// Runs before `dev` and `build` (npm `predev`/`prebuild`).
//
// In the `web/Dockerfile` build the manual is already `COPY`d straight to
// `src/manual/` (the repo-root build context has `docs/`, but `COPY web/`
// alone does not), so there this script finds no source and is a no-op.

import { existsSync, mkdirSync, readdirSync, copyFileSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const src = join(here, "..", "..", "docs", "ru", "manual");
const dest = join(here, "..", "src", "manual");

if (!existsSync(src)) {
  console.log(`[sync-manual] no source at ${src} -- assuming it was provided by the build (Dockerfile), skipping`);
  process.exit(0);
}

rmSync(dest, { recursive: true, force: true });
mkdirSync(dest, { recursive: true });

let n = 0;
for (const name of readdirSync(src)) {
  if (!name.endsWith(".md")) continue;
  copyFileSync(join(src, name), join(dest, name));
  n += 1;
}
console.log(`[sync-manual] copied ${n} manual file(s) into src/manual/`);
