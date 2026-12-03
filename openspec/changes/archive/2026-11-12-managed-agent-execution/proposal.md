> **Архив с неполной сборкой, 2026-11-12** (proof-driven-delivery, задачи 2.1 и 2.2). Дельта слита в `openspec/specs/managed-agent-execution/spec.md` без непостроенных требований; их текст и причина — в `unbuilt-requirements.md`.

# Опциональный управляемый пул автономных агентов

## Why

Пользователь выбрал опциональный сервис платформы при сохранении внешних
воркеров: `tasks/multiaagent_env/context-decisions.md:12`. Агент должен работать
на сервере без человека. `agent-task-orchestration` ранее оставил lifecycle
исполнителя внешнему пулу; это изменение явно расширяет принятое решение.

`ARCHITECTURE.md:265` уже задаёт Kubernetes Jobs и будущий Kata runtime для
изолированных workload, а `ARCHITECTURE.md:1148` — ephemeral agent workspace.
Нужен управляющий сервис, который применяет те же примитивы и общий task/run
контракт, не превращая основной HTTP server в постоянно активный agent loop.

## What changes

Новая capability `managed-agent-execution`: опциональный controller, выбор
профиля, Kubernetes Job/Kata, bounded concurrency, lease/fencing, события,
ожидание без pod, восстановление через agent-work-continuity и adapter contract.
REQ-MAE-001…009 выделены MCP 2026-09-14. M1-B, M2-B, M3-B, M4-B и M5-B
ратифицированы пользователем 2026-09-14.

## Impact

- Явный пересмотр только границы ownership из agent-task-orchestration:
  внешние workers и их claim/create-run путь сохраняются.
- Зависит от `agent-work-continuity` и `agent-profiles-and-access`.
- Использует Kafka/Redpanda, Postgres coordination, Kubernetes Job, BlobStore,
  SecretStore и MCP; server остаётся control-plane API, не host модели.
- Не строит общий CI engine и не встраивает OpenSpec/LLM в git hot path.
- Конкретный harness выбирается после spike; библиотека остаётся за адаптером.
