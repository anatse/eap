# S3 — финальная инженерная приёмка

Основание: Owner Review «S3 Acceptance and S2 GO». Проверка выполнена на
merged `master` = `4a593bedf` (merge MR `61ce6197`). Дополнительный
архитектурный аудит не проводился, scope S3 не расширялся.

## 1. Защита execution pin на путях изменения задачи

| Путь | Доказательство |
|---|---|
| REST `POST /tasks` (создание) | `agent_task_lifecycle::an_agent_cannot_change_an_execution_pin_but_can_change_ordinary_tags`: агент с пином → 403, обычные теги → 201 |
| REST `PATCH /tasks/{id}` (замена/удаление) | тот же тест: агент удаляет пин → 403; добавляет обычный тег при сохранённом пине → 200; человек меняет пин → 200 |
| MCP `create_task` | `agent_tasks_tests::an_agent_cannot_create_a_task_with_an_execution_pin_over_mcp`: агент → error «execution pin», обычные теги → ok, человек с пином → ok |
| seed / adoption / process-as-spine | пишут задачу внутренним repository-путём, не через agent-token HTTP/MCP; см. `crates/spec/src/store.rs` и `product_process_tests` (durable Explore task carries the resolved profile pin) |

Гард включён только для `token_kind = agent`; human, seed и adoption
сохраняют полномочие. Отдельной authorization-системы не вводилось:
используется существующая проверка токена.

## 2. Managed model admission, включая advisor

| Сценарий | Доказательство |
|---|---|
| executor: Run на v1, каталог опубликовал v2 | `model_admission_tests::admit_and_receipt_refuse_a_deployment_the_run_is_not_pinned_to` → 409, резерв не создан |
| advisor: Run запинен на advisor v1, каталог опубликовал v2 | `model_admission_tests::an_advisor_consultation_is_counted_in_the_database_against_the_profiles_limit` → HTTP admission 409; ledger продолжает использовать advisor version 1 |
| чужой deployment | тот же тест: 403 до ledger |
| binding Run↔deployment | существующий `model_core::ledger_postgres::managed_deployment_is_bound_to_run` (executor или advisor по origin) |

`DeploymentSettings` по-прежнему строится из тела текущей версии, но
admission отказывает, если текущая версия не равна закреплённой; ослабления
REQ-AOBS-005 нет, новая система бюджета не вводилась.

## 3. Retry / recovery: attempts, budget, effective configuration

- `persisted_profile_selection` требует ожидаемую пару deployment id/version:
  `tests::persisted_intent_keeps_the_profile_identity_across_reconciliation`
  (совпадение → ok, расхождение → ошибка с expected/actual).
- `deployment_from_explanation_reads_only_a_recorded_pair` — запись берётся
  только из durable intent; отсутствующая/частичная не угадывается.
- `max_attempts`, used budget, operation key и checkpoint не
  пересчитываются: изменений в этих путях нет; escalation остаётся явным
  исключением и один раз разрешает deployment нового профиля.
- `state_without_profile` оставляет несостоявшийся intent `pending`, а
  начатый — `blocked`; running attempts не останавливаются.

## 4. Legacy runs без подтверждённой конфигурации

- intent без Run и без записи deployment: первое разрешение допустимо;
- intent/Run без записи: `reconcile_managed_intents` блокирует с
  `retry_profile_unavailable` и текстом «refusing to re-resolve it silently»;
- retry без parent deployment: `reconcile_managed_retries` блокирует так же;
- checkpoints/evidence не удаляются, активные attempts не отменяются.

## 5. Сохранение контрактов

- `cargo test --locked -p agent-controller` (lib): **118 passed**, 1 ignored.
- checkpoint, fencing, authorization и human-only merge не менялись;
  S3 diff не затрагивает эти модули.
- Failing tests не скрываются: см. §6.

## 6. Полный последовательный прогон `agent-worker`

Команда:

```
cargo test --locked -p agent-controller --bin agent-worker -- --test-threads=1
```

Результат: **381 passed; 1 failed; 2 ignored**. Падает
`worker::tests::a_platform_restored_continuation_resumes_stages_without_reapplying_artifacts`
с `git fetch --deepen failed: fatal: 'origin' does not appear to be a git
repository`. Тест создаёт временный репозиторий без `origin`.

Это не регрессия S3:
- тест падает и при одиночном запуске;
- тот же тест воспроизведён с pre-S3 файлами controller
  (`4c8782a2b`) — результат идентичен;
- S3 diff не содержит `worker.rs`/`agent-worker` путей.

Зарегистрировано отдельной задачей: `93f81a0b-be93-426f-bb12-b312b557607c`
(не расширяет scope S3).

## 7. Follow-up этого ревью

Два пробела, найденные при проверке «все пути», закрываются отдельным
follow-up MR (не расширение архитектуры):

1. создание задачи агентом с пином (REST + MCP) — теперь 403;
2. advisor admission сохраняет закреплённую версию advisor deployment.

Red→green: оба гарда увидены красными (агент создавал задачу с пином; advisor
v2 допускался с 201) и зелёными после правки.

## 8. Границы

Живой платный managed run не запускался. Доказательства — существующие
тесты на реальном коде, disposable PostgreSQL и HTTP-роутах; живой dispatch
остаётся за владельцем. Run `2df0fb10` не возобновлялся.
