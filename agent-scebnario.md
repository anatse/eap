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

## Phase 9: multi-repository и adoption — новый зафиксированный прогон

29 августа 2026 года отдельный стендовый сценарий создал один System,
спецификацию и три независимых pull-зеркала с реальной Git-историей. Реальный
агентский PAT через `/mcp` выполнил чтение возможностей и требования, увидел
системное изменение с областью из трёх репозиториев и четыре immutable
snapshot-а (SPEC плюс три implementation-репозитория).

Затем агент вызвал `adopt_spec_change` для одного implementation-репозитория:
две строки `agent_task` были созданы со ссылками на `spec_change_task` и
`repository_change`, а статус изменился `PLANNED → IN_PROGRESS`. Агент реально
захватил одну задачу, после reimport SPEC-репозитория завершил её; ссылки не
исчезли. REST-эквивалент adoption также добавлен и задекларирован в OpenAPI.

Итог живого прогона: **18 проверок пройдены, 0 ошибок**. Машинные ответы без
токенов: [phase9-adoption-verified-3](demo/evidence/phase9-adoption-verified-3/).
Ключевые файлы: [adoption](demo/evidence/phase9-adoption-verified-3/mcp-adopt-spec-change.json),
[REST retry](demo/evidence/phase9-adoption-verified-3/rest-adopt-spec-change.json),
[claim](demo/evidence/phase9-adoption-verified-3/mcp-claim-task.json),
[complete](demo/evidence/phase9-adoption-verified-3/mcp-complete-task.json),
[final change](demo/evidence/phase9-adoption-verified-3/mcp-get-spec-change.json).

Профильные проверки после реализации: metadata **184/184**, server
`tests::spec_lifecycle::` **7/7**, OpenAPI contract **4/4**, `cargo check`
для `agentgw` и `server` — успешно. Миграция `0070-agent-task-spec-links.sql`
применена к Minikube PostgreSQL. Коммит не создавался.

### 9c-3: агент видит задачи изменения по репозиториям

В следующем живом прогоне добавлена MCP-возможность `list_change_tasks`.
После adoption агент получил агрегированный ответ по всем трём репозиториям
из scope изменения: у выбранного implementation-репозитория были видны две
задачи, и у каждой сохранились ссылки на исходную задачу спецификации и строку
жизненного цикла репозитория.

Итог прогона: **19 проверок пройдены, 0 ошибок**. Полные машинные результаты:
[phase9-adoption-verified-5](demo/evidence/phase9-adoption-verified-5/).
Ключевой артефакт: [агрегация задач через MCP](demo/evidence/phase9-adoption-verified-5/mcp-list-change-tasks.json).

### 9d-1: живой статус workspace

Добавлена MCP-возможность `get_workspace_status`. Она в момент вызова читает
реальный default branch каждого implementation-репозитория и сравнивает его с
immutable snapshot, а не с задержанным поисковым индексом. В ответе сохраняются
статус `repository_change`, baseline SHA, текущий SHA и флаг `diverged`.

Реальный прогон трёх pull-зеркал завершён с результатом **20 проверок из 20**:
[phase9-workspace-status-verified-1](demo/evidence/phase9-workspace-status-verified-1/).
Машинные ответы новой возможности:
[mcp-get-workspace-status.json](demo/evidence/phase9-workspace-status-verified-1/mcp-get-workspace-status.json).
[Проверка `diverged=true`](demo/evidence/phase9-workspace-status-verified-2/mcp-get-workspace-status-diverged.json).
Итог расширенного прогона: **21 проверка из 21**.
