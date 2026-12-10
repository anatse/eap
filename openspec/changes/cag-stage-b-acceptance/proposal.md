# Stage B: candidate-aware Merge Gate — операционная приёмка

## Почему

Stage A (REQ-CAG-001…008) принята и развёрнута: deployed `42cdf447`, schema 0261 (decision 33978529). Механизм кандидата-гейта доказан тестами, но обязательные acceptance-сценарии самой capability ещё не существуют — REQ-CAG-008 прямо требует ввести их отдельным change'ом и оценить развёрнутым гейтом по candidate-SHA. Это и есть Stage B: доказать, что механизм работает через настоящий жизненный цикл платформы, а не только в изолированных тестах.

Подтверждение проблемы — файл:строка:
- `apps/server/src/tests/cag_gate_tests.rs:14` — существующие тесты гейта (снапшот, baseline, авторизация, fail-closed, посторонние гейты);
- `apps/server/src/tests/checks_review_tests.rs:649` — exact-SHA/forged-evidence поведение declared check;
- `db/changelogs/0261-authorization-coordinates.sql` — координаты авторизации в развёрнутой схеме.

## Что меняется

- Новое требование REQ-CAG-010 в capability `candidate-aware-merge-gate`: 9 обязательных сценариев (`acceptance: required`), каждый с исполняемым `verify:` (точный контекст + команда, B2).
- 8 сценариев — прямые binding'и на существующие тесты Stage A (маппинг в tasks.md, каждая команда реально запускает заявленный тест; zero-tests не является acceptance).
- 1 сценарий — живой жизненный цикл: отдельный fixture-change с обязательным сценарием, снятым через person-only `authorize_required_scenario`, его MR смержен обычным гейтом **до** acceptance-MR Stage B; исполняемый verifier проверяет реальные платформенные артефакты (fixture MR, merge status, evaluated SHA, acceptance records, authorization, provenance) на SHA Stage B, не подменяя их provenance (B2).
- Новый MCP-тест person-only авторизации (grant несёт pinned candidate/base/branch/baseline; чужой head инвалидирует).

## Чего это не делает

- Не повторяет и не перепроектирует механизм Stage A.
- Не трогает реальные SDEL-обязательства и MR 9d4780e8.
- Не вводит UI для авторизации: используется существующий person-only `authorize_required_scenario`.
- Архивация Stage B — последующий lifecycle milestone, а не предпосылка собственного merge (B1).

## Impact

- Capability `candidate-aware-merge-gate` (+1 требование, 9 сценариев).
- `.platform/tasks.yaml` — новые declared tasks (`cag-gate-suite`, `noop-evidence`, `cag-stage-b-live`).
- Зависимость: Stage A смержена и развёрнута (42cdf447) — выполнено. Циклических acceptance-зависимостей нет (проверено по DAG, B1).
- B3: перед запросом авторизации Owner'у предъявляются точное снимаемое обязательство, canonical_scenario_id, operation, rationale, координаты (candidate/base/branch/baseline) и состояние Merge Gate до авторизации; авторизацию выполняет Owner лично.
