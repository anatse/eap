// Every translation key the spec components use must exist in both locale files. Reads the real
// component sources and the real locale JSON (no copied key list), so a key added to the wrong
// section of a locale file -- which i18next renders as the raw key -- fails here.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import test from "node:test";
import { buildSpecTree } from "./specNav.ts";

const dir = new URL(".", import.meta.url);
const locales = {
  en: JSON.parse(readFileSync(new URL("../../locales/en.json", import.meta.url), "utf8")),
  ru: JSON.parse(readFileSync(new URL("../../locales/ru.json", import.meta.url), "utf8")),
};

/// A key counts when it is a string or has i18next plural forms (`key_one`/`key_other`/...).
function has(locale: unknown, key: string): boolean {
  return hasExact(locale, key) || ["_one", "_few", "_many", "_other"].some((suffix) => hasExact(locale, key + suffix));
}

function hasExact(locale: unknown, key: string): boolean {
  let node = locale;
  for (const part of key.split(".")) {
    if (typeof node !== "object" || node === null || !(part in node)) return false;
    node = (node as Record<string, unknown>)[part];
  }
  return typeof node === "string";
}

function staticKeys(): Map<string, string> {
  const found = new Map<string, string>();
  for (const file of readdirSync(dir)) {
    if (!file.endsWith(".tsx")) continue;
    const source = readFileSync(new URL(file, dir), "utf8");
    for (const match of source.matchAll(/\bt\(\s*"([A-Za-z0-9_.]+)"/g)) found.set(match[1]!, file);
  }
  return found;
}

test("static keys used by the spec components exist in en and ru", () => {
  const keys = staticKeys();
  assert.ok(keys.size > 20, "the scan found the components' keys");
  for (const [key, file] of keys) {
    for (const [name, locale] of Object.entries(locales)) {
      assert.ok(has(locale, key), `${name}.json has no "${key}" (used in ${file})`);
    }
  }
});

test("keys the navigator and breadcrumbs build from node labels exist", () => {
  const tree = buildSpecTree({
    capabilities: [{ key: "c", title: null }],
    changes: [{ source_repo_id: "r", slug: "s", title: null, archived_at: "2026-01-01T00:00:00Z" }],
    details: new Map([["s", { proposal: "p", tasks: [{}], deltas: [{ capability_key: "c" }] }]]),
  });
  const keys = new Set<string>();
  const walk = (nodes: typeof tree) => {
    for (const node of nodes) {
      if (node.kind === "group") keys.add(`repo_spec_page.nav.group_${node.label}`);
      if (node.kind === "artifact" || node.kind === "file") keys.add(`repo_spec_page.nav.artifact_${node.label}`);
      walk(node.children ?? []);
    }
  };
  walk(tree);
  assert.ok(keys.size >= 5, "groups and artifacts were walked");
  for (const key of keys) {
    for (const [name, locale] of Object.entries(locales)) assert.ok(has(locale, key), `${name}.json has no "${key}"`);
  }
});
