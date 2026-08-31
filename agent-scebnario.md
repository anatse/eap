# Agent showcase — зафиксированный сценарий

## Цель

Показать Enterprise Git Platform как рабочую инфраструктуру для AI-агентов:
агент получает ограниченные полномочия, самостоятельно находит контекст,
предлагает изменение, проходит изолированную проверку, открывает Merge
Request, оставляет provenance и может быть немедленно отключён оператором.

## Исторический последовательный сценарий: несколько агентов и stacked MR

30 августа 2026 года первоначальная версия сценария была расширена и реально выполнена на живом
стенде через HTTP, Git Smart HTTP, два MCP Streamable HTTP-сеанса, Postgres,
Keycloak и Kubernetes.

**Итог: 33 проверки пройдены, 0 ошибок.** В этой версии второй агент работал
после завершения первого; актуальная параллельная версия приведена ниже.

1. Агент 1 получил отдельный scoped grant, прочитал OpenSpec-требование,
   проиндексировал Rust-код, создал атомарное изменение и открыл родительский
   draft MR.
2. Человек перевёл родительский MR в ready; автоматическая проверка
   `.platform/verify.yaml` завершилась успешно.
3. Агент 2 получил отдельный scoped grant и отдельную MCP-сессию, прочитал
   diff родительского MR и создал инкрементальный коммит поверх его ветки.
4. Агент 2 прошёл изолированную Kubernetes-проверку и открыл дочерний draft
   MR с `stacked_on_mr_id` родительского MR.
5. До слияния цель дочернего MR была веткой родителя. После ручного слияния
   родителя платформа автоматически изменила цель дочернего MR на `main`;
   родитель получил `merged`, дочерний остался `open`.
6. Журнал Agent Activity содержит действия обоих агентов с моделями
   `specification-agent` и `implementation-agent`.
7. Оба гранта отозваны; следующий MCP-вызов получил отказ авторизации.

Машинное доказательство находится в стабильной папке
[presentation-stacked-mr-20260830](demo/evidence/presentation-stacked-mr-20260830/):

- [результат 33/33](demo/evidence/presentation-stacked-mr-20260830/result.json);
- [manifest без токенов](demo/evidence/presentation-stacked-mr-20260830/manifest.json);
- [дочерний stacked MR](demo/evidence/presentation-stacked-mr-20260830/01-stacked-mr-child.png);
- [родительский MR со стеком после слияния](demo/evidence/presentation-stacked-mr-20260830/02-stacked-mr-parent-after-merge.png);
- [состояние до слияния](demo/evidence/presentation-stacked-mr-20260830/03-before-parent-merge.json);
- [состояние после слияния](demo/evidence/presentation-stacked-mr-20260830/05-after-parent-merge.json);
- [активность двух агентов](demo/evidence/presentation-stacked-mr-20260830/06-two-agent-activity.json).

## Расширенный параллельный прогон: три агента и два stacked MR

30 августа 2026 года сценарий был повторно расширен и реально выполнен на
живом стенде через HTTPS, Git Smart HTTP, три MCP-сеанса, Postgres, Keycloak и
Kubernetes.

**Итог: 41 проверка пройдена, 0 ошибок.**

1. Агент 1 создал базовое изменение для `REQ-AUTH-001`, прошёл семантический
   поиск, SCIP-индексацию, Kubernetes-проверку и открыл родительский MR.
2. Агент 2 и агент 3 одновременно получили отдельные scoped grant и MCP-сеансы,
   прочитали diff родителя и создали разные коммиты в разных ветках.
3. Каждый дочерний коммит прошёл собственную проверку; из-за ограничения
   продукта «одна Kubernetes-проверка на субъекта» сами проверки корректно
   выстроились в очередь, пока поиск, предложения и открытие MR выполнялись
   параллельно.
4. Оба агента открыли draft stacked MR на одном родителе. Пересечение их окон
   зафиксировано в `30-parallel-agent-run.json` как `overlap: true`.
5. После ручного слияния родителя оба дочерних MR остались открытыми, сохранили
   связь с родителем в статусе `merged` и автоматически получили цель `main`.
6. Agent Activity различает `specification-agent`, `implementation-agent` и
   `boundary-agent`; затем все три grant были отозваны, а следующие MCP-вызовы
   получили отказ.

Машинные и визуальные доказательства находятся в стабильной папке
[presentation-parallel-stacked-mr-20260830](demo/evidence/presentation-parallel-stacked-mr-20260830/):

- [результат 41/41](demo/evidence/presentation-parallel-stacked-mr-20260830/result.json);
- [пересечение окон агентов](demo/evidence/presentation-parallel-stacked-mr-20260830/04-parallel-run.json);
- [MR агента 2](demo/evidence/presentation-parallel-stacked-mr-20260830/01-agent-two.png);
- [MR агента 3](demo/evidence/presentation-parallel-stacked-mr-20260830/02-agent-three.png);
- [родительский MR с двумя дочерними после слияния](demo/evidence/presentation-parallel-stacked-mr-20260830/03-parent-after-merge.png);
- [активность трёх агентов](demo/evidence/presentation-parallel-stacked-mr-20260830/10-three-agent-activity.json).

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

## Phase 9e: Agent Run и возврат feedback

31 августа 2026 года сценарий был повторён после добавления durable-событий
feedback. Агент через MCP прочитал OpenSpec-требование, принял изменение,
создал `Agent Run` с временным grant и immutable Context Pack, выполнил
изменение и открыл MR. Затем тот же запуск получил через MCP намеренно
проваленную проверку и review со статусом `changes_requested`.

Платформа через outbox и consumer сохранила оба события, адресовала их
исходному запуску, перевела его в `waiting_feedback`, после чего агент
возобновил работу. Дополнительно проверены ACL-фильтрация трассы и наличие
связей до commit и MR в Agent Activity.

**Итог: 17 проверок пройдены, 0 ошибок.** Машинные доказательства находятся
в [phase9e-feedback-verified-6](demo/evidence/phase9e-feedback-verified-6/):
[результат](demo/evidence/phase9e-feedback-verified-6/result.json),
[manifest](demo/evidence/phase9e-feedback-verified-6/manifest.json),
[две записи feedback](demo/evidence/phase9e-feedback-verified-6/07c-agent-run-feedback.json),
[состояние `waiting_feedback`](demo/evidence/phase9e-feedback-verified-6/07d-agent-run-waiting-feedback.json).

Это подтверждает маршрутизацию feedback к Agent Run. Полный correction commit
и успешный повторный check после возобновления дополнительно подтверждены в
расширенном прогоне ниже.

## Phase 9e: полный correction loop

В расширенной версии агент сначала зафиксировал исходный commit в durable
workspace, после feedback возобновил тот же Agent Run и создал второй commit
через `commit_workspace_changes` с `expected_old_sha`. Затем через MCP был
опубликован успешный повторный check на новом SHA, а
`get_merge_request_feedback` показал этот SHA как текущий source tip и
успешный результат проверки.

**Итог: 22 проверки пройдены, 0 ошибок.** Машинные доказательства:
[результат](demo/evidence/phase9e-correction-loop-verified-2/result.json),
[manifest](demo/evidence/phase9e-correction-loop-verified-2/manifest.json),
[correction commit](demo/evidence/phase9e-correction-loop-verified-2/07f-correction-commit.json),
[successful recheck](demo/evidence/phase9e-correction-loop-verified-2/07g-successful-recheck.json),
[MR feedback после recheck](demo/evidence/phase9e-correction-loop-verified-2/07h-feedback-after-recheck.json).
