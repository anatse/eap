# Ответ «почему change слит и разрешён» одним вызовом (Ф2 архитектуры v2, седьмой срез)

## Why

`openspec/changes/architecture-v2/design.md` (около строки 1279) обещает: запрос «почему разрешено» — обход графа Evidence от `Released` назад. Сегодня есть только ответ по одному переходу.

- `explain_product_process_transition` (`crates/spec/src/store.rs`, около 1247; REST `apps/server/src/spec_api.rs`, около 838) отвечает по одному переходу одного исполнения. MCP-инструмента для него нет, страницы в UI нет.
- Чтобы узнать, почему change слит, нужно вручную сложить: коммиты change'а (`agent_provenance`), строки Evidence по ним (`list_evidence`), ответ по каждому переходу и связь коммита с Run и задачей. Одного вызова нет.
- Рёбер между строками Evidence нет, рекурсивного запроса нет (`grep "WITH RECURSIVE"` находит только граф задач, `crates/metadata/src/agent_task.rs:1112`). Состояния «Released» в модели нет: `RepositoryChangeStatus` — `Planned`, `Ready`, `InProgress`, `Completed`, `Verified`, `Merged` (`store.rs:245`).

## What changes

- Capability `release-why-allowed` (REQ-RWA-001…004): один ответ по `repository_change`: что слито, какие коммиты, по каждому переходу исполнения какие требования закрыты какими строками Evidence, откуда взялся каждый коммит (Run, задача).
- Корнем служит `repository_change` в статусе `Merged` (RWA-D1). Ответ строится сводом по переходам и записям `agent_provenance`, без новой таблицы и без `WITH RECURSIVE` (RWA-D2). Поверхности: REST, MCP-инструмент и блок на странице change'а (RWA-D3).
- Поправки RWA-D6…RWA-D8 (2026-10-29, по первому вызову на стенде): `merged` читается по merge request'ам, коммиты включают merge-коммиты, размер ответа ограничен (REQ-RWA-005).
- Решения RWA-D1…RWA-D3 приняты пользователем 2026-10-28; RWA-D4 и RWA-D5 вынесены на решение (`design.md`).
- Не входит: состояние `Released` в модели, рёбра между строками Evidence, новые виды Evidence, живой запуск схемы 2.

## Impact

- Capability: новая `release-why-allowed`. `evidence-gated-transitions` и `evidence-graph` не меняются.
- Код последующей реализации: функция в `crates/spec/src/store.rs`, маршрут в `apps/server/src/spec_api.rs`, инструмент в `crates/agentgw/src/tools/evidence.rs`, блок на странице change'а в `web/`.
- Зона отдельного согласия: инструмент MCP меняет `crates/agentgw/src/golden/tool_surface.json` (горячая зона). Согласие на это изменение запрашивается до задачи 2.1.
- Слово «рекурсивный» из `architecture-v2/design.md` §15 в буквальном смысле не выполняется: обход идёт по известной глубине (change → исполнение → переходы → строки Evidence → коммит → Run → задача). Это называется в `design.md`.
- Зависимостей от других change'ов нет.
