> **Отозван 2026-11-12** (proof-driven-delivery, инвентаризация, задача 2.4). Change не построен и не ведёт к цели метрики; дельта в `openspec/specs/` не слита, задач на платформе нет. Основание: `openspec/changes/proof-driven-delivery/inventory.md`, раздел «Отозвать».

# Build identity backend для Dev verification

## Why

В платформенном master `0ac42e44d5d199430d2bf2d2ee7e32660a700cb5` уже есть MCP `get_backend_build_info` и `BackendBuildInfo` (`crates/agentgw/src/lib.rs:205-265`), но SHA читается из runtime-переменной и Docker build её не встраивает. REST-маршрута `/build-info` нет (`apps/server/src/main.rs:1326-1335`); Dev verification требует точный `code_sha` (`apps/server/src/dev_verification.rs:117-118`). Поэтому переданный SHA ещё нельзя сопоставить с исполняемым backend.

## What changes

Добавить build metadata с точным Git SHA сборки backend, авторизованный REST/MCP просмотр этой идентичности и сравнение с `code_sha` в Dev verification. Отсутствующий SHA и несовпадение должны оставаться явным отрицательным результатом.

## Impact

Изменение затрагивает сборку backend, диагностический REST/MCP-контракт и Dev verification. Существующий Jenkins `dev-jenkins` proof stand может проверить передачу параметра через адаптер, но его echo не доказывает, что приложение было развёрнуто или запущено. Dev evidence должна называть фактически наблюдавшийся источник SHA.
