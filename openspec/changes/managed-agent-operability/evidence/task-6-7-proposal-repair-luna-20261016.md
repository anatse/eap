# Evidence для задачи 6.7: bounded proposal repair

**Основа:** `b4ddac9d0f5e1833b745471271865fdad3102783`  
**Manual Agent Run:** `ef4108c9-fbb2-49d4-98c5-1f011eaf7a18`  
**Task:** `b8c409e6-9f6d-422c-a83a-cef2ceacf388`  
**Scenario:** `REQ-MAR-006 / Proposal требует дочитать один источник`  
**scenario_key:** `1ae6167bc1eecab94063b69c3a4b1eb6adaf1be47930669169a9f375a8ff350b`

## Поведенческая проверка

Красный прогон выполнен на том же service integration test в изолированном scratch. На время прогона из пути repair был удалён вызов `StoredProposalCandidate::apply`; сервис вернул `outcome=repair`, сохранил `task_unknown_requirement_ref`, не создал branch/commit/MR, а тест потребовал публикацию исправленного кандидата и завершился ошибкой. Вызов восстановлен до зелёных прогонов.

Пройдено на зафиксированном scratch от указанной основы:

- `cargo test --locked -p server tests::proposals_tests::proposal_repair_ -- --nocapture` — **3 passed, 0 failed**. Проверены фактическая `tools/list` schema, отсутствующие источники с неизвестными pin/range и отказ публикации без их чтения, durable bounded patch с сохранением несвязанных файлов, stale hash, пять одновременных запросов с bounded завершением, повтор после потерянного ответа, consumed candidate и cross-run idempotency key rejection.
- `cargo test --locked -p agent-controller a_result_the_platform_sends_back_for_repair_reaches_the_model_and_the_repaired_one_ends_the_run -- --nocapture` — **1 passed, 0 failed**. Worker сначала читает `seed.txt`, затем отправляет только repair payload с тем же candidate hash; скрытые IDs остаются вне предложенной модели схемы.
- `cargo test --locked -p agentgw the_tool_surface_is_the_one_the_golden_file_records` — **1 passed, 0 failed** после обновления tool-surface golden.
- Одноразовый runner связал `spec::parse` и `select_scenario_tasks` на настоящих файлах: `Resolved`, выбран `managed-proposal-repair`, closure ровно `managed-proposal-repair-worker` и `managed-proposal-repair`.

Широкий фильтр `cargo test --locked -p agentgw tool_surface` дал **17 passed, 1 failed**: существующий scanner `merge_tool_surface_tests::every_platform_tool_the_coding_worker_calls_itself_is_in_its_own_tools_list` в `crates/agentgw/src/tests/merge_tool_surface_tests.rs:193` ищет не менее пяти буквальных `.call("mcp__...")` только в `apps/agent-controller/src/worker.rs`; проверка не покрывает отдельный `worker_propose.rs`. Scanner и `worker.rs` этим изменением не менялись. Точный golden test отдельно прошёл.

Strict clippy gate не зелёный. `cargo clippy --locked -p agentgw -p agent-controller -p server --tests -- -D warnings` остановился на существующих предупреждениях в server, включая `model_catalog.rs` (`result_large_err`, indexing) и `oci_registry.rs` (`unwrap_used`). После устранения одного `unnecessary_unwrap` в затронутом worker файле gate `cargo clippy --locked -p agentgw -p agent-controller --all-targets -- -D warnings` остановился на неизменённом `apps/agent-controller/src/bin/../worker.rs:1129` (`dead_code`, `stream_chat_with_output_cap`). Новые package/test targets не перекомпилировались после этого результата.

## Ограничения доказательств

Legacy source ledger хранит тип/ссылку/инструмент без source SHA и диапазона. Поэтому ответ repair сохраняет `source_sha: null` и `range: null`, не восстанавливает их по текущей ветке и не принимает непрочитанный источник: полный candidate и source ledger проверяются существующим validator повторно. Сериализация использует session-scoped PostgreSQL advisory try-lock на отдельном соединении; каждый активный submit временно расходует одно дополнительное DB connection, а конкурент получает retryable busy.

Проверка реального worker image на точном rebuilt image digest **не выполнена**. Local scripted worker test и настоящая gateway schema проверяют свои соответствующие артефакты, но не доказывают собранный image. Task 6.7 остаётся `in_progress`; этот Run не закрывает её.

## SHA-256 ключевых проверенных артефактов scratch

- `crates/agentgw/src/tools/proposal.rs`: `7c96f39c5579a70767347a787523813f07aab4293b8bf250e47f6648e140e67f`
- `apps/server/src/tests/proposals_tests.rs`: `7c3573d89a6d393e11d39ef18e57d3b533fe954d4eda85a7885d75f1629eb38e`
- `apps/agent-controller/src/worker_propose.rs`: `c27a810e62c94818d220e22a0132204ddd917d34c315434b985bbade60744e58`
- `crates/agentgw/src/golden/tool_surface.json`: `f9bafd587b0c52ed7095428174f459a180ae0afec017357fe7fb830a99dc912d`
- `openspec/changes/managed-agent-operability/specs/managed-agent-operability/spec.md`: `0cd2ac228482fd6abf5140ef820eb814352f4d7a78b7242aecd017cc598f9b49`
- `.platform/tasks.yaml`: `96cdaadeb9c977eb11c1dd7004fec687d3e2afd759e32572af7b29817ae008fa`
