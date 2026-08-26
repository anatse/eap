# Phase 8 correction — Configurable inventory model & conformance kinds

**Status:** design proposal, supersedes the single-row `8e` in `tasks/phase-8-architecture-model.md` and amends decisions §8.11/§8.17/§10.12 of `tasks/architecture-model-plan.md`.
**Cause:** the inventory design in `tasks/architecture-model-plan.md` and `tasks/phase-8-context.md` (2026-08-25 `8c` entry check) was made *without* the real product documentation now available at `tasks/pipeline_docs/pipe/documentation/`. That entry check explicitly says the format was "resolved the same way §8.11 resolved the identical problem" — i.e. invented. This document replaces the invented part with a model grounded in a real product's real mechanisms.
**Author:** Opus, acting as architect, spawned 2026-08-26 per user request to correct the phase-8 inventory approach after studying `tasks/pipeline_docs/pipe/documentation/` (a real CI/CD/deploy product's own docs).

---

## 0. On the two documentation trees

They are **not** divergent versions of the same document, and the difference is structural, not editorial:

- `tasks/pipeline_docs/pipe/documentation/documents/…` is the **umbrella product (DOT)** doc set. Its `architecture/*.md` files are mostly Sphinx aggregators — e.g. `documents/architecture/components.md` is 40 lines of `{include} ../../CDJE/documentation/documents/architecture/components.md` plus the same for DTDS/CIJE/AENG.
- `tasks/pipeline_docs/pipe/documentation/CDJE/documentation/documents/…` is the **CDJE component's own** source doc set that gets included. Its `components.md` is the actual 16-row component table.

`diff` reports all five same-named `architecture/*.md` files as differing, and `CDJE/.../architecture/failure-scenarios.md` exists only under `CDJE/`. But that is the include-vs-included relationship, not two forks. **Both are canonical; `documents/` is the entry point, `CDJE/documentation/documents/` is the leaf content.** Only `CDJE`, `DTDS`, `CIJE`, `AENG` have such sub-trees (16 markdown files total, vs 328 under `documents/`).

---

## 1. What the real product actually does

Seven mechanisms matter here. Every one of them is something our shipped model cannot express.

### 1.1 A stand is a *resolution context*, not a file

`documents/CDJE-repositories-management/repositories-structures.md` states the precedence chain twice, verbatim:

- for the global stand repo: `репозиторий -> директория конфигураций (блок) -> сектор`
- for a per-subsystem stand repo: `репозиторий -> ветка -> директория конфигураций (блок) -> сектор`

A "block" is a top-level directory in the repo (`b1`, `b2`, `dev`, `ift`) selected by the `CONFIG_DIR` job parameter; a "sector" is an overlay directory (`extra_*` in common, `inventory_*` in a subsystem repo) selected at run time, whose same-named files are merged over the block's. Branches carry AS-release versions (`subsystems-and-as-releases-management.md`). And there are *three repo types* per stand: `pipeline`, `common`, and one `fp_repository` per installed subsystem.

Our model: `Environment { name, inventory_path }` (`crates/architecture/src/parser.rs:89-94`). One stand = one file path in one repo. None of the four axes exist.

### 1.2 Config is a layered stack across several repos, not one inventory

`documents/CDJE-config-files-handling/templatizing.md` contains two tables that are literally a source-precedence matrix ("what is parameterized" × "by which source" × "how to reference it"). The chain for one deployed component:

1. the component's **distribution** ships defaults at `package/conf/config/parameters/*.conf|*.y?ml` (`R1.7-yaml-migration.md` §1.1);
2. `MIGRATION_FP_CONF` migrates those into the stand's **per-subsystem git repo** (`CDJE-repositories-management/migration-fp-conf.md`);
3. an operator edits stand-specific values there;
4. the stand's **`common` repo** supplies globals — `parameters/_extra.conf`, `parameters/_extra.yaml`, `parameters/common.conf.yml`, `installer/system/efs/config/parameters/_global*`, plus `environment.json`, `subsystems.json`, `multiClusters.json`, `hosts/globalInventory`;
5. a **sector** overlays any of it.

Note especially `_global.resources.conf`, described in `documents/architecture/data-schemas.md` as "Конфигурационный файл, содержащий **список адресов конечных точек сервисов**". That is the real-world L2 fact source, and it is a *stand-global* file, not per-service.

### 1.3 Dialects are plural, typed, and their key namespaces must not collide

From `migration-fp-conf.md` §2.2 and §3, and `R1.7-yaml-migration.md`:

| dialect | parsing rule | source |
|---|---|---|
| `.conf` | flat java-properties, dotted keys | migration-fp-conf.md §2.2.3 |
| `.conf.yml` | YAML syntax, migrated **"как .conf-файлы БЕЗ ВЛОЖЕННОСТИ"** | migration-fp-conf.md §2.2.3 |
| `.yaml` / `.yml` | arbitrary nesting, comments, anchors | R1.7 §"Общие правила" 1 |
| `.json` | nested | migration-fp-conf.md §2.2.1 |
| `globalInventory`, `inventory` | Ansible INI: `[group]`, `host ansible_host="…"`, `[g:children]` | `CDJE-deployment/CDJE-any_apps/any_apps.md` |
| `*.j2` | Jinja template, copied not merged | R1.2-configure-migrate-fp.md |

And a hard cross-file invariant, `R1.7-yaml-migration.md` §"Ограничения использования":

> 1. В YAML файлах **нельзя** создавать параметры, которые уже существуют в .conf файлах.
> 2. В разных YAML файлах **нельзя** создавать одинаковые параметры.

That is a *conformance rule about the key namespace itself*, in the customer's own product.

### 1.4 Values reference other values, in four syntaxes, resolved lazily

- `${global.wmqcf.kshKF.qmgrSvrconnChannel}` — `CDJE-developers-config-files/config-files-fp_name-conf.md`
- `{{ lookup('custom_vars','my.param.pampam', default=lookup('custom_vars','another.param')) }}` — `templatizing.md`
- `{{ global.stand.name }}` for nested YAML — `templatizing.md`
- `{{ configEnv.param }}` / `{{ fpConfig.param }}` / `{{ groups['g'] }}` / `{{ hostvars['g'][0].ansible_host }}` — `templatizing.md`
- file-level: `@@include=`, `@@runtimeInclude=`, `$ref`, `$runtimeRef` — `R1.4-separate-environment.md` §2–3

`R1.7-yaml-migration.md` §3.1: *"шаблонизация переменной идет исключительно в момент обращения к ней"* — resolution is lazy, at point of use.

**Consequence for us, and it is fatal to the shipped L2:** in a real repo, `LEDGER_URL` is not `https://ledger:8443`. It is `{{ lookup('custom_vars','ledger.host') }}:{{ lookup('custom_vars','ledger.port') }}`, and `ledger.host` lives in a *different file in a different repo*. `crates/architecture/src/l2.rs::evaluate` matches literal normalized address strings. On real data it would resolve nothing.

### 1.5 Reconciliation on re-migration is a first-class, *per-stand configurable* policy

Two independent rule systems, both real:

**`__fp.yml`** (`CDJE-repositories-management/R1.2-configure-migrate-fp.md`) — ordered rule groups (`versionConf`, `core`, optional `extraYaml`), each rule `{command: merge|copy, parameters: {sourceDir, targetDir, resultDir, includes, overwrite, mergeConfiguration}}`, where:

```yaml
mergeConfiguration:
  keep: [".*"]                 # don't delete these keys even if deleted upstream
  rewrite: [".*"]              # force-overwrite these keys
  includesProperties: [".*"]
  excludesProperties: [".*"]
  arrayMergeStrategy: "UNIQUE_NEW_FIRST / UNIQUE_OLD_FIRST / TAKE_OLD / TAKE_NEW / CONCATENATE"
  keysOrderStrategy: "OLD_KEY_FIRST / NEW_KEY_FIRST"
  propertyMergeStrategy: "SAVE_OLD / REWRITE / NEW_VALUE / REMOVE_OLD / SKIP"
```

**`__migration-rules.yml`** (`CDJE-config-files-handling/R1.4-separate-environment.md` §4.3) — ordered typed rules over ant-style globs:
`ignore`, `ignoreIfNotSectorFilter`, `rewrite`, `createIfNotExists`, `migrateConfTool`, `merge` (with `migratorOpts: "--never-delete '.*'"`, `"--rewrite '' --never-delete '#.*'"`), `remove`.

Base merge semantics (`migration-fp-conf.md` §2.2): new keys appended with the distribution's value; keys deleted upstream are deleted; **existing values are never changed** ("администратор мог единоразово заполнить корректными стендоспецифичными значениями"); a `!` prefix forces a rewrite.

And decisively: **the rules file is itself per-stand data.** `R1.2-configure-migrate-fp.md` §"Изменение файла правил миграции" — the client copies `__fp.yml` into their own `common` distribution at `package/conf/__fp.yml`, releases it, migrates it to the stand, and *that* file wins over the product's default. The policy is configuration, not product code. This is exactly what the user means by "настраиваемой, пригодной для сопровождения разных типов inventory для разных стендов."

### 1.6 A key-set identity check already exists, as a named, two-mode check

`CDJE-config-files-handling/checkIdentityParamsFail.md`: after first-stage templating (so `for`/`if` are already expanded), the **key sets** of the distribution's `.conf` files and the stand's config-repo files are compared — *"Сверка параметров производится только в части **ключей** параметров, значения не участвуют в сравнении."* Mismatch → `ERROR` or `WARNING` depending on `checkIdentityParamsFail` in `environment.json`. The message names, per file, the non-identical key set on each side.

Two things follow. First, this is a **third conformance family**, orthogonal to address-based L2 and symbol-based L3 — the plan's §4 finding table doesn't contain it. Second, and this is the key unlock: **keys-only comparison is compatible with §10.1's "raw inventory content is never stored"**, because keys are explicitly permitted (§10.1: *"Допустимо: имя ключа и нормализованный хост"*). The security requirement and the new check are not in tension.

### 1.7 The product's own generic validator is the architecture we should copy

`CDJE-pipeline-guides/Qvalidate.md` describes a two-stage tool:

1. **`jsoner.py`** — normalizes a *directory* of heterogeneous files into **one canonical JSON object**:
   - `{"<full/path>": {"raw": "<text>", "structure": { …parsed… }}, …}`
   - plus `"distrib_structure": { …directory tree, leaves = "FILE"… }`
   - supported: JSON, YAML, **CONF (`преобразование в древовидную структуру по точкам-разделителям`)**, other (raw only)
   - include/exclude masks on full path
   - *"В случае ошибок преобразования узел (node) не создается"* — a broken file degrades, it doesn't fail the run.
2. **`cuevet*.sh`** — validates that JSON against CUE schemas anchored at exactly three points (§4): `distrib_structure` (directory shape), `<file-mask>.structure` (parsed shape), `<file-mask>.raw` (text search).

This is the correct decomposition and it is *not* what we built: **dialect-specific normalization → one canonical tree → dialect-agnostic declarative rules.**

---

## 2. Diagnosis — six concrete defects in what we shipped

1. **"One stand = one file."** `parser.rs:89-94` (`RawEnvironment { name, inventory_path }`). No repo, no ref, no block, no overlay, no multiple files. Cannot describe any of §1.1.

2. **`parse_inventory` conflates three jobs.** `crates/architecture/src/inventory.rs:48-61` — `RawService { element, address, version, references }` hardcodes *fact extraction* (which key is an address? which is a version? which element does this belong to?) into the *wire shape*. No real dialect has those field names. Dialect decoding, fact extraction, and normalization are three separable concerns fused into one `deny_unknown_fields` struct.

3. **`references: Vec<String>` assumes literal addresses.** Per §1.4 they are template expressions resolved against other layers. `l2.rs::evaluate` (`crates/architecture/src/l2.rs:80-108`) would produce zero `UndeclaredRelation` findings on real data — and, worse, *every* declared relation as a `DeadRelation`.

4. **One address per `(element, environment)`.** `db/changelogs/0048-arch-deployment.sql`: `deployment_unit … address TEXT … UNIQUE (element_id, environment_id)`. Real components expose several endpoints at once (ingress/egress, http/https/mtls, MQ, JDBC) — `_global.resources.conf` is literally a *list* of service endpoint addresses, and `CDJE-pipeline-guides/Qvalidate.md`'s own example ConfigMap carries `…istio.ingress.route.spec.host.https.appFQDN`, `…istio.ingress.route.spec.host.http.appFQDN`, `…istio.egress.se.tcp.db.number`, `…istio.egress.se.tcp.kafka.number` for one service.

5. **Layering is not represented at all.** `deployment_store.rs::replace_deployment_units` is a flat delete-then-insert per `(repo, environment)`. Nothing records which file/layer/key a fact came from, so we can never (a) explain a finding, (b) run a key-set check, (c) detect that a stand-local edit diverged from the distribution default. Also note `inventory_ref`/`config_digest` are copied *identically onto every `deployment_unit` row* from the same file — genuine redundancy that belongs on a per-source row.

6. **The conformance engine has no extension point.** `apps/server/src/architecture_conformance.rs:168-175` hardcodes `"l3"` and `"l2"` keys into `details`, and `is_blocking` is a single repo-level boolean (`0051-architecture-conformance-setting.sql`). Adding a third check kind, with its own severity, has no seam.

### 2.1 A live bug found while reviewing this

`apps/server/src/architecture_conformance.rs:137-152` iterates `model.environments` and calls `evaluate_l2` for each — with **no guard for "this stand has no imported inventory at all."** `l2.rs:102-106` then emits a `DeadRelation` for every relation not backed by a resolved edge. So a repo that declares

```yaml
environments:
  - {name: prod, inventory_path: deploy/prod.yaml}
  - {name: stage, inventory_path: deploy/stage.yaml}
```

but has not yet committed those files produces `|relations| × |environments|` false `DeadRelation` findings on every check run. `l3.rs` got this exactly right (`L3Report::IndexMissing` vs `Findings(vec![])`, per `8d-1`'s own DoD `3-L3-6`) — `l2.rs` has no equivalent. This is independent of everything else here and should be fixed regardless.

---

## 3. The corrected model

Five first-class concepts. The invariant that drives all of them: **making the *sources* configurable must not change the *comparison*.** `evaluate_l2`'s algorithm does not change.

### 3.1 Environment = a named, ordered stack of config sources

`architecture.yaml` grows, backwards-compatibly:

```yaml
environments:
  - name: prod
    sources:                      # ordered, lowest precedence first
      - repo: common-config       # optional; default = this repo
        ref: master               # optional; default = repo's default branch
        path: b1                  # the "block"
        dialect: dot-common
      - repo: billing-config
        ref: release/R1.0
        path: b1
        overlay: extra_prod       # the "sector"
        dialect: dot-fp
    rules: deploy/inventory-rules.yaml
```

`inventory_path: X` remains valid and is desugared to `sources: [{path: X, dialect: builtin}]` with the built-in rules — so `8c`/`8d`'s existing tests and the zero-config path stay green. This is one-to-one with `репозиторий -> ветка -> блок -> сектор`, generalized.

`repo` resolution reuses `architecture_api.rs::binding_is_visible`'s existing name→`RepoId` resolution within `org_id` — no second lookup mechanism, and `§8.14` (cross-repo binding reads the default branch) is preserved as the `ref` default.

### 3.2 Dialect = `(path, bytes) → canonical config document`, and nothing else

Copy `jsoner.py`'s shape, minus `raw`:

```rust
pub struct ConfigDocument {
    pub path: String,              // repo-relative, inside the source's own `path`
    pub format: DocumentFormat,    // properties | yaml | json | ini_inventory | opaque
    pub structure: serde_json::Value,   // nested; dotted .conf keys expanded per Qvalidate §3.1
}
```

`raw` is deliberately absent: a dialect *may* look at raw bytes, we never carry or store them (§10.1 / `S-3`, enforced the same way `InventoryEntry` enforces it today — by the return type having no field for it). A file that fails to decode yields no document and a per-source note, mirroring `jsoner.py`'s *"В случае ошибок преобразования узел не создается"* and our own §8.15 posture.

**A dialect never mentions `element`, `address`, `relation`, or `version`.** That is the whole point of moving the boundary.

Built-in dialects, all pure functions in a new `crates/architecture/src/dialect.rs`:
`properties` (`.conf`, dot-expansion), `yaml`, `json`, `conf_yml` (YAML syntax, **flat** — `migration-fp-conf.md` §2.2.3), `ini_inventory` (Ansible groups/hostvars → `{groups: {g: [{host, vars}]}}`).

### 3.3 Overlay = a pure precedence function with provenance

Given N decoded documents in layer order, produce the effective value per key **plus where it came from**:

```rust
pub struct EffectiveValue { pub key: String, pub layer_index: usize, pub source_ref: String, pub value: serde_json::Value }
pub fn overlay(layers: &[Vec<ConfigDocument>], policy: &OverlayPolicy) -> Vec<EffectiveValue>;
```

`OverlayPolicy` supports a **deliberately small subset** of `mergeConfiguration`: scalar = higher layer wins (`TAKE_NEW`, default) or `keep` (`TAKE_OLD`, by key glob); map = deep-merge (the real product's own §2.2.1 rule 1: *"Map объекты сложились"*); list = `TAKE_OLD` (its default: *"List объекты остались без изменений"*) or `CONCATENATE`. We replicate the *decision axes*, not the seven-valued enums.

### 3.4 Extraction rules = declarative, per-stand, dialect-agnostic

This is what our design is missing entirely, and it is what makes the thing *configurable* rather than *hardcoded*. Shape modeled on `__fp.yml`'s ordered rules and Qvalidate's anchor points:

```yaml
# deploy/inventory-rules.yaml
extract:
  - endpoint:
      files: "**/parameters/_global.resources.conf"
      key:   "^(?<element>[^.]+)\\.endpoint\\.(?<endpoint>[^.]+)$"
      value: address
  - endpoint:
      files: "**/configmaps/*.conf.yaml"
      at:    "data"
      key:   "^(?<element>[a-z-]+)\\.ose\\.istio\\.ingress\\.route\\.spec\\.host\\.(?<endpoint>https?)\\.appFQDN$"
      value: address
  - reference:
      files: "**/conf/config/parameters/*.conf"
      key:   "^(?<element>[^.]+)\\..*\\.(url|host|baseUrl|endpoint)$"
      value: address
  - version:
      files: "**/version.conf"
      key:   "^(?<element>.+)\\.version$"
resolve:
  syntaxes: [dollar_brace, jinja_lookup, jinja_path]
  max_depth: 8
```

Three properties that make this safe and reviewable:

- **Rules are data in the repo**, reviewed through the same MR flow as `architecture.yaml` (and editable through `8b`'s existing editor for free). A customer with an odd layout writes rules, not a plugin.
- **Rules contain no executable code** — path glob (reuse `git::glob::glob_covers_path` from `8a-3`, not a second matcher) plus a bounded regex with named captures over the canonical tree. Regex compilation is bounded/limited the same way `parser.rs`'s budgets are.
- **The value side always exits through `crate::normalize_address`** (§10.1's "единственная точка"), unchanged.

`element` is a *named capture*, so element attribution is data-driven; an unmatched element name is skipped exactly as `replace_deployment_units` already skips one today.

### 3.5 Resolution = a bounded substitution step, not a template engine

Between extraction and normalization, resolve `${a.b}` / `{{ lookup('custom_vars','a.b') }}` / `{{ a.b }}` against the merged effective-value map. Bounded `max_depth`, cycle detection, unresolved → the value is **dropped** (same "skip, don't guess" posture `l2.rs` already documents for unmatched addresses at `l2.rs:85-87`), and the *fact of being unresolved* becomes a reportable, low-severity finding rather than a silent zero.

Explicitly out of scope: `{% if %}`/`{% for %}`, filters (`| bool`, `| int`), `groups[]`/`hostvars[]`, `@@runtimeInclude=`/`$runtimeRef` (they reach into a *distribution artifact* we don't have). See §6.3 (renumbered §7 below).

---

## 4. The 8e plugin boundary — what changes

**Verdict: the direction is right, the *output type* is wrong, and — contrary to the framing in the task — reconciliation does *not* belong in the plugin.**

### 4.1 The output type is wrong

The plan's §3 and test `4-P1` name it precisely:

> `a_wasm_adapter_turns_a_real_vendor_inventory_into_the_same_normalized_json_the_builtin_parser_produces`

"the same normalized JSON the builtin parser produces" = `services: [{element, address, version, references}]` — i.e. **architecture facts**. That forces every customer's adapter to re-implement element attribution, address extraction, version discovery and normalization, and it puts untrusted code in charge of the semantics, which is precisely what makes §10.12 ("вывод плагина нормализуется как недоверенный") expensive.

**Corrected: the adapter's output is a `ConfigDocument` (§3.2) — dialect decoding only.** Consequences:

- §10.12 shrinks from a *semantic* trust decision to a *shape* check: bounded JSON tree, bounded depth/node count, strings only. Same class of check `parser.rs`'s budgets already do.
- `S-24` (`a_plugin_that_copies_a_secret_from_the_inventory_into_an_element_name_has_it_stripped`) becomes **structurally impossible rather than defended against**: the adapter can no longer emit an element name at all. Element names come from the rules file, which is reviewed in-repo. This is the same "enforced by construction, not by convention" reasoning `inventory.rs`'s own module doc uses for `S-3`.
- `4-P1` gets a better main test: *"a WASM dialect adapter and the built-in `properties` dialect produce the identical `ConfigDocument` for the identical bytes"* — a much stronger equivalence claim than the old one, because both sides then feed the *same* extraction engine.
- `4-P2`/`4-P3`/`4-P4`/`4-P5` (fuel, memory, ungranted-import link failure, malformed output attributed to the adapter) carry over unchanged. `crates/plugin/src/lib.rs`'s `call_bytes_to_bytes` ABI (`memory` + `alloc(i32)->i32` + `transform(i32,i32)->i64`) is reusable **as-is**, and its no-host-imports property (`lib.rs:20-27`) is exactly right for a pure decode.

### 4.2 Reconciliation should stay in the core, and the reason is that we don't write

This is the crux of the question posed. The real product's merge machinery is elaborate *because it writes the merged result back into a git repo* where an operator's hand-edits are at stake — hence `--never-delete`, `keysOrderStrategy`, comment/anchor preservation, the `!` force modifier, the fixed output formatting rules.

**We never write config. We read and compare.** So what we need is not a merger producing a new file, it is a **deterministic overlay function** yielding effective value + provenance (§3.3). That is a pure function over already-decoded canonical documents, with no dialect knowledge — therefore no plugin involvement.

The concrete contract change that *is* required: **the adapter is called per file, not per stand.** `(path, bytes) -> ConfigDocument`, N calls, one per file in the source. The old framing ("bytes of the inventory → normalized JSON", one call) cannot express a stand whose config is 40 files across 3 repos. That, not reconciliation, is what "one normalize call isn't enough" actually cashes out to.

Corollary for `WasmHost`: `WasmLimits` is currently per-`load`. A per-file loop needs either module reuse across calls (fuel is per-`Store`, so it would need re-`load` per file) or an explicit per-source fuel budget. Cheapest honest answer: re-`load` per file, accept the compile cost, measure, and revisit only if a real source has hundreds of files. `WasmHost::load` compiles from bytes each time today (`crates/plugin/src/lib.rs:271-284`); a module cache keyed by adapter digest is an obvious later optimization, not a phase-8e prerequisite.

---

## 5. Schema and pure-function changes

### 5.1 Schema

| change | table | why |
|---|---|---|
| **new** | `environment_source (id, environment_id, repo_id NULL, git_ref TEXT NULL, path TEXT NOT NULL, overlay TEXT NULL, dialect TEXT NOT NULL, layer_index INT NOT NULL, source_ref TEXT NOT NULL, content_digest TEXT NOT NULL, last_import_error TEXT)` | §3.1. Also absorbs `inventory_ref`/`config_digest`, which today are duplicated identically onto every `deployment_unit` row from the same file. |
| **new** | `deployment_endpoint (id, element_id, environment_id, name TEXT NOT NULL, address TEXT NOT NULL, source_id → environment_source)` | §2 defect 4. `name` = the `endpoint` named capture (`http`, `mtls`, `mq`, `db`). |
| **new** | `config_key (id, environment_id, source_id, element_id NULL, key TEXT NOT NULL, value_digest TEXT NOT NULL, layer_index INT NOT NULL)` | §1.6. **Keys and digests only, never values** — which is exactly what a key-set identity check needs, and exactly what §10.1 permits. |
| **alter** | `deployment_reference` + `source_id`, `config_key TEXT NULL`, `resolved BOOLEAN NOT NULL DEFAULT true` | An L2 finding today cannot say *which config key* produced the edge; §10.1 explicitly permits the key name. `resolved` carries §3.5's honest "we couldn't resolve this template". |
| **alter** | `deployment_unit`: `address` becomes nullable-and-deprecated (populated from the endpoint named `primary`, or the sole endpoint) then dropped in a follow-up | keeps `8c`/`8d` tests green during the transition. |
| **alter** | `architecture_conformance_setting` + `blocking_kinds TEXT[] NULL` | per-check-kind blocking; `NULL` = "all kinds when the existing boolean is on", so no behavior change for existing rows. |

`environment` itself is unchanged (`(org_id, name)` stays right — a stand belongs to the project, per `0048`'s own reasoning).

### 5.2 `l2.rs`

```rust
pub struct Target { pub element: String, pub endpoint: Option<String>, pub address: String }
pub struct ConfigReference { pub from_element: String, pub config_key: Option<String>, pub address: String }
```

- `endpoint`/`config_key` travel into finding text only; the matching algorithm is **unchanged** — still by address, still one environment per call, still "unmatched is ignored, never guessed at."
- The invariant `3-L2-7` ("this module's signature carries no SCIP concept") gets a sibling worth stating and testing: **`l2.rs`'s signature carries no *dialect* concept either.** Configurability lives entirely upstream of this function.
- **New, and required (§2.1):** `evaluate` must distinguish "no source data for this stand" from "data says no edge", exactly as `L3Report::IndexMissing` does. Add `L2Report::SourcesMissing { environment }` vs `L2Report::Findings(Vec<L2Finding>)`, and have `run_and_publish` publish `"l2": {"status": "sources_missing"}` instead of manufacturing `|relations|` false `DeadRelation`s.

### 5.3 New pure function: key-set identity

`crates/architecture/src/identity.rs`, same no-I/O discipline as `l2.rs`/`l3.rs`:

```rust
pub struct LayerKeys { pub source_ref: String, pub layer_index: usize, pub path: String, pub keys: BTreeSet<String> }

pub enum IdentityFindingKind {
    MissingKey        { key: String, declared_in: String, absent_from: String, environment: String },
    ExtraKey          { key: String, present_in: String, no_longer_declared_in: String, environment: String },
    DuplicateKeyAcrossFiles { key: String, files: Vec<String>, environment: String },
}
```

Two checks fall out of one input, matching the two real rules:

- **`checkIdentityParamsFail` analogue** — per corresponding file, compare key sets between adjacent layers. Findings name only keys and file paths.
- **`R1.7` §"Ограничения" analogue** — one key declared in two files of the same stand, and specifically in both a `.conf` and a `.yaml`.

**Be honest about the limit.** `checkIdentityParamsFail.md` compares the stand repo against *the built distribution after first-stage templating*. We have no distribution artifact and no templating stage. We can only compare **layer-vs-layer within git** — i.e. distribution-defaults-as-committed vs stand-overrides-as-committed, where both happen to live in repos we host. That is genuinely useful and genuinely narrower. It must be said in the check-run text, not discovered at a demo — same discipline as the plan's own §11.3 delivery condition for L3.

---

## 6. Staged plan

Granularity matches `tasks/phase-8-architecture-model.md`. The old single `8e` row is superseded.

### 8e — Configurable inventory sources & dialects

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| 8e-0 | Entry check + decision record | TODO | This document saved under `tasks/`; `8e`'s old row in `phase-8-architecture-model.md` rewritten; an append-only entry in `tasks/phase-8-context.md` recording that (a) §8.11's "own minimal YAML" is now the *default*, not the *only*, inventory shape, (b) `4-P1`'s own test name is superseded (§4.1), (c) `l2.rs` gains an `IndexMissing`-style report (§2.1) — with the same "this is a genuinely new decision that changes an already-shipped file" honesty the `8c-2` entry already uses. |
| 8e-1 | `l2.rs`: `L2Report::SourcesMissing` | TODO | **Do this first and independently** — it's a live false-positive fix (§2.1), not part of the rework. `evaluate` returns `L2Report`; `run_and_publish` publishes `status: "sources_missing"` and emits no findings for a stand with no `deployment_unit`/`deployment_reference` rows. Test: a model with 2 relations × 2 declared-but-unimported environments produces **zero** findings, not four. Mirrors `3-L3-6`'s own shape. |
| 8e-2 | `architecture.yaml` — `environments[].sources[]` + `rules` | TODO | `parser.rs` extension: `{repo?, ref?, path, overlay?, dialect}`, ordered = precedence, `deny_unknown_fields`, `MAX_SOURCES_PER_ENVIRONMENT`. `inventory_path: X` still parses and desugars to a one-source list with `dialect: builtin` — proven by a test asserting the two spellings produce the identical `Model`. Cross-repo `repo` resolution reuses the existing name→`RepoId`-within-`org_id` lookup; `ref` defaults preserve §8.14. |
| 8e-3 | `dialect.rs` — canonical document + built-in dialects | TODO | Pure, no I/O. `ConfigDocument { path, format, structure }`, **no `raw` field at all** (`S-3` by construction, same as `InventoryEntry`). Dialects: `properties` (dot-expansion per Qvalidate §3.1), `yaml`, `json`, `conf_yml` (**flat**, per `migration-fp-conf.md` §2.2.3), `ini_inventory` (Ansible groups/hostvars). Resource budgets per `parser.rs`'s own discipline. A file that fails to decode yields `None` + a note, never an error that fails the source (`jsoner.py`'s own posture, and our §8.15). Tests include a real `.conf.yml` proving it does **not** nest. |
| 8e-4 | `layers.rs` — precedence with provenance | TODO | Pure. `overlay(layers, policy) -> Vec<EffectiveValue { key, layer_index, source_ref, value }>`. Scalars: higher layer wins / `keep` by glob. Maps: deep-merge (`migration-fp-conf.md` §2.2.1 rule 1). Lists: `TAKE_OLD` default / `CONCATENATE`. Tests transcribe the doc's own worked examples from `migration-fp-conf.md` §2.2.1–2.2.3 verbatim as fixtures. (Named `layers.rs`, not `overlay.rs` — that name is already taken by `overlap.rs`'s own concern.) |
| 8e-5 | `rules.rs` — extraction rules file + engine | TODO | Own minimal YAML (§3.4): `extract: [{endpoint|reference|version, files, at?, key, value?}]`. Path matching reuses `git::glob::glob_covers_path` (`8a-3`) — no second matcher. Named captures `element`/`endpoint`. Bounded regex compilation + `MAX_RULES`. Every `value: address` exits through `crate::normalize_address` — asserted by a test that a rule cannot produce an un-normalized address. |
| 8e-6 | `resolve.rs` — bounded reference substitution | TODO | Pure. Three syntaxes: `${a.b}`, `{{ lookup('custom_vars','a.b'[, default=…]) }}`, `{{ a.b }}`. `max_depth`, cycle detection, unresolved → dropped **and flagged** (`resolved: false`). Test the doc's own real example: `local.parameter: "{{lookup('custom_vars','global.parameter')}}"` resolving against `_extra.yaml`'s `global.parameter: "value"` (`R1.7-yaml-migration.md` §3.1). Test that `{% if %}` / `| bool` / `groups[…]` are **not** evaluated and yield "unresolved", not a guess. |
| 8e-7 | Schema + store | TODO | Migrations `0053`–`0055` per §5.1. `ArchitectureStore` methods in `deployment_store.rs`: `replace_environment_sources`, `replace_deployment_endpoints`, `replace_config_keys`; `deployment_reference` gains `source_id`/`config_key`/`resolved`. Per-source replace scoped to `(repo, environment, source)` so re-importing one layer never touches another — the `2-E1` property, one level finer. Round-trip tested against real Postgres. |
| 8e-8 | Import consumer rework | TODO | `apps/server/src/architecture_import.rs::import_environments` becomes: for each environment → for each source (in layer order) → `list_tree` the source's `path` → decode each file via its dialect → `layers::overlay` → `rules` extraction → `resolve` → `normalize_address` → store. A source that fails wholesale records `environment_source.last_import_error` and leaves that source's previous rows untouched (`2-E6`, per source). `2-E2`/`2-E5`/`2-E6` re-proven against a multi-source stand; the existing single-file tests stay green unmodified via 8e-2's desugaring. |
| 8e-9 | WASM dialect adapter (per-file contract) | TODO | `(path, bytes) -> ConfigDocument`, one call per file, over `crates/plugin`'s existing `call_bytes_to_bytes` ABI — **no new host imports**, so `4-P4` holds unchanged. `4-P1` becomes "a WASM dialect adapter and the built-in `properties` dialect produce the identical `ConfigDocument` for the identical bytes." `4-P2`/`4-P3`/`4-P5` unchanged. §10.12 reduces to a bounded-shape check on the returned tree (depth/nodes/string-length), reusing `parser.rs`'s budget constants rather than a second set. `S-24` restated as a *structural* property: the adapter has no way to emit an element name. Adapter install requires `admin` on the org and is audited (§10.12, unchanged). **Take last, and only against a real customer file** — the original ordering note's reasoning still holds. |

### 8f — Key-set identity conformance

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| 8f-1 | `identity.rs` — pure key-set sverka | TODO | §5.3. No I/O, no dialect concept in the signature. Both checks (`checkIdentityParamsFail` analogue; `R1.7` duplicate-key-across-files analogue). Fixtures transcribed from `checkIdentityParamsFail.md`'s own worked example (`param.second` vs `param.third`) and `R1.7`'s own `myConfFile.conf`/`myYamlFile.yaml` collision example. Findings carry **keys and paths only** — a test asserts no finding can carry a value. |
| 8f-2 | Per-kind blocking + wiring into the check run | TODO | `architecture_conformance_setting.blocking_kinds`; `run_and_publish` gains `"identity": {"findings": […]}` alongside `"l2"`/`"l3"`, and `conclusion = Failure` only when a *blocking kind* has findings. Existing rows (boolean only) behave exactly as today — proven by a test on a pre-migration-shaped row. The check-run text states the scope limit from §5.3 (git-vs-git, no distribution artifact) explicitly. |
| 8f-3 | Visibility + surfacing | TODO | `element_repos_referenced_by` extended to identity findings; `redact_details_for_caller` covers the new `"identity"` key — reusing `architecture_api.rs::binding_is_visible`, not a second implementation (the `8d-4f` precedent). A finding whose file path is in a repo the caller can't read is dropped, proven both directions over real HTTP, same three-repo-org fixture shape as `1a-R1`/`1a-R2`. |

**Ordering.** `8e-1` first and standalone (it's a bug fix). `8e-2` next (everything reads the declaration). `8e-3`→`8e-6` are four pure functions with zero I/O, independently testable, and can be taken in any order or in parallel — matching this crate's own "one focused file per concern" convention. `8e-7`/`8e-8` are the I/O half and need all four. `8f-1` needs only `8e-3` (it consumes key sets, not addresses) and can land before `8e-8`. `8e-9` last.

---

## 7. What we deliberately do NOT replicate

Named explicitly so a later session doesn't "helpfully" add them.

1. **Anything that writes.** `MIGRATION_FP_CONF`, `CLEANUP_FP_CONFIG`, `migratorOpts`, `keysOrderStrategy`, `propertyMergeStrategy`'s five-valued enum, comment/anchor-preserving YAML round-tripping, the `!` force modifier, and the whole "Форматирование итогового файла" section of `migration-fp-conf.md`. We are a conformance checker; we never produce a merged file, so roughly four-fifths of that machinery has no purpose here. We take only the *effective-value* semantics (§3.3).

2. **Jenkins/Ansible/WebSphere plumbing.** `playbooks_fpi` / `playbooks_default` / `DEFAULT_PLAYBOOKS_*` / `nestedPlaybooks` (`CDJE-deploy-job/DEFAULT_PLAYBOOKS.md`), extension points, `credentials` blocks, Nexus GAV + `versionFilter`, `multiClusters.json` cluster APIs, the WebSphere object graph (`config-files-fp_name-conf.md`'s `credit_card.object.*=on|off|disabled`), MQ/Kafka resource config, `settings.xml`. None of it is architecture; all of it would be scope creep.

3. **Full Jinja2/Ansible evaluation.** `{% if %}`/`{% for %}`, filters, `groups[]`/`hostvars[]`, `@@runtimeInclude=`/`$runtimeRef` (which reach into a *distribution artifact* the platform doesn't have and shouldn't fetch). Executing customer templates inside the conformance path is unbounded compute plus an injection surface, for zero conformance value. We do bounded variable substitution and report "unresolved" honestly (§3.5).

4. **CUE.** Qvalidate's *anchor-point* idea is right and we take it (`structure` vs directory tree). A full CUE evaluator is a large dependency and a second policy language inside the product. Rules stay in the same minimal YAML `architecture.yaml` already uses. Revisit only when a customer genuinely needs constraint logic we can't express.

5. **Secrets.** `pipeline_vault.conf` / `environment_vault.conf` decryption, sector-merged encrypted files (`repositories-structures.md` §2.3 rule 2: *"файлы расшифровываются, сливаются... и после зашифровываются обратно"*). We must never decrypt anything. A source whose files are encrypted is skipped with a visible, explicit reason. §10.1 and §10.13.

6. **Network probing.** Already an invariant, §10.13, restated because a `deployment_endpoint` table makes "just check if it's up" tempting. Addresses are compared as strings. Ever.

7. **`distrib_structure`-style directory-shape rules.** Qvalidate validates directory layout too; that's a build-artifact-QA concern, not architecture conformance. The `ConfigDocument.path` field is retained (so it's addable later without a schema change) but no rule kind consumes it in this plan.

---

## 8. Honest risks

- **This is a larger change to shipped code than the original `8e` was.** `8c-3`'s `inventory.rs` becomes the `builtin` dialect + a default rules set rather than the only path. Mitigated by `8e-2`'s desugaring keeping every existing test green unmodified — but that mitigation must be *proven by a test*, not assumed.
- **`ini_inventory` (Ansible) is the one dialect where our canonical-document shape is a real modeling choice, not a transcription.** Groups-with-children, host vars, and group vars don't have one obvious JSON shape. Recommend spiking that one dialect against a real file (per `IMPLEMENTATION_PRINCIPLES.md` §3) before committing `8e-3`'s enum.
- **Extraction rules are a new user-facing DSL**, and DSLs grow. The named-capture + glob shape is deliberately the smallest thing that covers the real examples in `templatizing.md` and `Qvalidate.md`. If the first real customer needs more than that, that is a signal to reconsider, not to grow it silently.
- **`8f`'s scope limit is real** (§5.3). Say it in the check-run text and in the customer conversation, not after the demo — the same mistake §11.3 already warns about for L3.

---

## Critical files for implementation

- `crates/architecture/src/parser.rs` — `Environment`/`RawEnvironment` (`:89-94`, `:154-158`, `:310-323`); where `sources[]`/`rules` land and where `inventory_path` desugaring goes.
- `crates/architecture/src/inventory.rs` — today's single hardcoded dialect; becomes the `builtin` dialect plus a default rules set.
- `crates/architecture/src/l2.rs` — `Target`/`ConfigReference` reshaping and the `L2Report::SourcesMissing` fix (`:47-59`, `:80-108`).
- `crates/architecture/src/deployment_store.rs` — `replace_deployment_units` becomes per-source; new endpoint/config-key writers.
- `apps/server/src/architecture_import.rs` — `import_environments` (`:177-240`) is the whole multi-source pipeline's home.
- `apps/server/src/architecture_conformance.rs` — `run_and_publish` (`:112-176`), where the `sources_missing` guard and the third check kind wire in.
