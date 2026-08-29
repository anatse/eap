# Agent showcase — зафиксированный сценарий

## Цель

Показать Enterprise Git Platform как рабочую инфраструктуру для AI-агентов:
агент получает ограниченные полномочия, самостоятельно находит контекст,
предлагает изменение, проходит изолированную проверку, открывает Merge
Request, оставляет provenance и может быть немедленно отключён оператором.

## Реальный результат

Сценарий был выполнен 29 августа 2026 года на реальном demo-стенде через
HTTP, Git Smart HTTP, MCP Streamable HTTP, Postgres и Kubernetes.

**Итог: 23 проверки пройдены, 0 ошибок.**

Проверенный путь:

1. Созданы отдельные организация и репозиторий.
2. В репозиторий загружен Rust-проект с OpenSpec-спецификацией
   `REQ-AUTH-001`.
3. Спецификация импортирована в projection и отображена в UI.
4. Агент через MCP получил scoped grant с ограничением по репозиторию,
   инструментам, путям и TTL.
5. Агент выполнил browse, keyword search, semantic search, индексацию Rust
   через SCIP и поиск ссылок на символы.
6. Одним MCP-вызовом создано атомарное изменение двух файлов в новой ветке.
7. Изменение проверено в эфемерном Kubernetes Job.
8. Агент открыл draft Merge Request.
9. После перевода MR в ready автоматически запустилась проверка
   `.platform/verify.yaml` с context `agent/validate`.
10. Агент оставил review, а действия появились в Agent Activity.
11. Grant отозван через UI; следующий MCP-вызов получил отказ авторизации.

## Артефакты прогона

- [Машинный результат](demo/evidence/agent-showcase-20260829-075358/result.json)
- [Manifest без токенов](demo/evidence/agent-showcase-20260829-075358/manifest.json)
- [OpenSpec в UI](demo/evidence/agent-showcase-20260829-075358/01-open-specification.png)
- [MR и успешная проверка](demo/evidence/agent-showcase-20260829-075358/02-merge-request-build.png)
- [Agent Activity](demo/evidence/agent-showcase-20260829-075358/03-agent-activity.png)
- [Активный grant](demo/evidence/agent-showcase-20260829-075358/04-agent-grant-active.png)
- [Отозванный grant](demo/evidence/agent-showcase-20260829-075358/05-agent-grant-revoked.png)

## Ссылки на живой demo-репозиторий

- [Repository](https://localhost:5173/repos/22b20401-64e0-4415-b574-85d51ff3f601/tree)
- [Specifications](https://localhost:5173/repos/22b20401-64e0-4415-b574-85d51ff3f601/spec)
- [Merge Request](https://localhost:5173/repos/22b20401-64e0-4415-b574-85d51ff3f601/merge-requests/ccdaef18-ce8c-42ef-aefb-f39321b968c3)
- [Agent Activity](https://localhost:5173/repos/22b20401-64e0-4415-b574-85d51ff3f601/agent-activity)

## Как повторить

```bash
./demo/run-demo.sh up
./demo/run-agent-demo.sh
```

Новый прогон создаёт отдельную timestamped-папку в `demo/evidence/` и не
записывает PAT в результаты.

## Граница текущей реализации

OpenSpec projection, чтение требований и связка «спецификация → контекст
агента → изменение → проверка → MR» работают. Полного автономного planner-а,
который превращает произвольную спецификацию в готовый код без участия
агента, в текущей версии ещё нет.
