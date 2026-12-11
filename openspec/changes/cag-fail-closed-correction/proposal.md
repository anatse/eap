# Why

Два живых fail-open пути Merge Gate подтверждены на fixture MR e246508b (decision records ba59926f, 47187f8e, 5e4f3551; owner-скриншот Web UI):

1. **Потеря change identity при замене MR** — `apps/server/src/spec_traceability.rs:299-304`: identity-join только `WHERE ap.merge_request_id = $1`. Коммиты amendment-ветки получили provenance под прежним MR `92696ce7`; replacement MR `e246508b` разрешает ноль change'ей → пустой список блокеров → молчаливый проход с принятыми обязательствами. Нарушает REQ-CAG-002 (baseline разрешается по change) и REQ-CAG-007 (fail-closed при неопределённом candidate).
2. **Missing snapshot классифицирует change как новый** — `apps/server/src/spec_traceability.rs:441-490`: при `snapshot_count == 0` candidate всегда ведётся как genuinely new; ADDED-дельта принятого change даёт пустой набор touched-требований → пустой baseline → REMOVED обязательства не сравниваются никогда. Нарушает REQ-CAG-002/006/007.

Контракт достаточен: новые нормативные требования не создаются (см. specs/candidate-aware-merge-gate/spec.md — маркер без дельты).

# What changes

Только `required_scenario_blockers` (`apps/server/src/spec_traceability.rs`) и его тесты (`apps/server/src/tests/cag_gate_tests.rs`):

- **Fix A (identity)**: slug-identity разрешается объединением provenance по `merge_request_id` ИЛИ по собственному provenance head-коммита MR; результат как и прежде агрегируется по `(slug, spec_change)`; неоднозначность (slug → несколько change'ей) — существующий fail-closed. Историческая provenance не переписывается.
- **Fix B (classification)**: при `snapshot_count == 0` change классифицируется как genuinely new ТОЛЬКО если его директория `openspec/changes/<slug>/specs` отсутствует на pinned target-base; наличие директории означает, что change уже принят — merge блокируется fail-closed с указанием change, причины и штатного действия восстановления (`create_spec_change_snapshot`). Target-base используется только для детекции принятости, не как fallback-baseline. Snapshot creation lifecycle не меняется.
- **Traceability**: если candidate-дерево содержит директорию change, разрешимого в зарегистрированные change этого репозитория, но ни один из двух provenance-join'ов его не приносит — явный fail-closed blocker (не пустой список).
- Регрессионные тесты: 10 обязательных кейсов владельца, независимый red→green по каждому дефекту.

# Impact

- Capability: `candidate-aware-merge-gate` (REQ-CAG-002/006/007 — поведение приводится в соответствие с уже принятым контрактом).
- Код: `apps/server/src/spec_traceability.rs` (одна функция + хелпер чтения дерева), тесты `apps/server/src/tests/cag_gate_tests.rs`.
- Зависимостей от других change'ов нет. Fixture MR e246508b и snapshot `c678da40` не затрагиваются; новые mandatory acceptance-сценарии не вводятся (риск bootstrap-deadlock исключён).