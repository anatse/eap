# Model Gateway и границы crate'ов (фаза Ф0 архитектуры v2)

## Why

Фаза Ф0 из change `architecture-v2` (состав согласован пользователем 2026-10-15,
[`../architecture-v2/design.md`](../architecture-v2/design.md), раздел 24.1). Проверка кода
`master` `38393b736` показала, что квота токенов и запрет выхода к моделям соблюдаются
кодом worker'а, а не платформой:

- Worker получает ключ провайдера в переменной окружения Job'а
  (`apps/agent-controller/src/worker.rs:488`, `required("AGENT_WORKER_MODEL_API_KEY")`). Ключ
  кладёт в run Secret controller, получив его от платформы
  (`apps/agent-controller/src/lib.rs:1158`; в Job — `lib.rs:1832`).
- Worker сам проходит цепочку «admit → вызов модели → report»
  (`managed_model_turn_for`, `worker.rs:2300`): сервер допускает запрос
  (`apps/server/src/agent_runs.rs:1210`), но модель вызывает worker собственным клиентом
  (`worker.rs:1138`). Worker без этой цепочки или с изменённым кодом квоту обходит.
- Есть ещё клиенты к моделям в сервере: проверка модели
  (`apps/server/src/model_verify.rs:143`, `:486`, `:725`). Объявленный `ModelAdapter`
  (`crates/adapter-contracts/src/openai_compatible.rs:282`) нигде не вызывается.
- Решение 3 `model-deployment-token-budget` (`output_cap_parameter`) не реализовано: worker
  шлёт лимит ответа только как `max_tokens` (`worker.rs:1105`), а каталог отвергает поле как
  неизвестное (`crates/metadata/src/model_catalog.rs`, `deny_unknown_fields`;
  [evidence spike 2.1](../architecture-v2/evidence/2.1-output-cap.md)).
- Правила границ crate'ов зашиты в код `xtask lint-deps` (`apps/xtask/src/main.rs:120-165`), а
  часть трейтов на границах платформы не имеет реализации в production
  ([ADR-V2-004](../architecture-v2/adr/ADR-V2-004-spi-with-first-implementation.md)).

Дополнительный hop со стримингом измерен: +0,6…0,7 мс к TTFT по медиане и до 9,3 мс по p95 на
Ollama стенда ([evidence spike 2.2](../architecture-v2/evidence/2.2-gateway-latency.md)).

## What changes

**Новая capability `model-gateway`** (REQ-MGW-001…010): отдельный процесс `model-gateway` —
единственный путь managed-вызовов к моделям и единственный держатель ключей провайдеров.
Он принимает run grant, проверяет admission и резервирует токены перед исходящим запросом,
передаёт ответ потоком, закрывает резерв фактическим usage, помечает потерянный ответ как
unknown, подставляет имя параметра лимита ответа из настройки deployment (`output_cap_parameter`)
и обслуживает проверки модели. Переход идёт в три шага: shadow, enforce, отзыв ключа.

**Новая capability `workspace-boundaries`** (REQ-WSB-001…002): `xtask lint-deps` по таблице
вместо зашитых правил и `xtask lint-spi` для трейтов без реализации.

Пять срезов: S1 уборка (включая удаление `GitProviderAdapter`), S2 gateway-проброс в режиме
shadow, S3 gateway принуждает (ядро admission и ledger выносится из `apps/server` в crate
Model-контекста), S4 cutover и отзыв ключа, S5 доказательства и эксплуатация.

## Impact

- **Capability:** новые `model-gateway`, `workspace-boundaries`. Сочетается с
  REQ-AOBS-004/005 (`model-deployment-token-budget`): те же правила admission и резерва, но
  исполняются на gateway.
- **Код:** новый `apps/model-gateway`; новый crate ядра Model-контекста (admission, ledger,
  оценка input); `apps/server` (`agent_runs.rs`, `model_catalog.rs`, `model_verify.rs`),
  `apps/agent-controller` (`worker.rs`, `lib.rs`), `crates/agentgw`
  (`record_agent_run_usage`), `crates/adapter-contracts`, `crates/metadata`
  (`model_catalog.rs`, `agent_run.rs`), `apps/xtask`, страница Models в `web`, манифесты k8s и
  `docs/ru/manual`.
- **Зависимость от `model-deployment-token-budget`:** задачи 2.4 (ключ только при допущенном
  запросе) и 6.1 уже выполнены и слиты (2.4 — commit `7d91af0c7`); срезы S3/S4 убирают
  промежуточный механизм 2.4 вместе с endpoint'ом выдачи ключа. Задачи 5.1 и 5.2 открыты:
  доказывать ли их сейчас на текущем механизме или только на gateway (срез S5) — решение
  пользователя ещё не принято (первое решение опиралось на неверную предпосылку).
- **Зависимость от `architecture-v2`:** это его фаза Ф0; решения AV2-D4, AV2-D3 и ADR-V2-003,
  004, 005, 006 — основа.
- **Горячая зона:** `worker.rs` и `controller/lib.rs` меняют и другие линии работы; срез S4
  согласуется с владельцем критического пути.
- **Вне change'а:** полный раскол `crates/metadata`, `AgentRuntime` (Ф3), Identity Broker (Ф1),
  Context Fabric.
