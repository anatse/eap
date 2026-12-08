# Design: execution-control-ui

## Контекст (подтверждено по коду)

Действующие маршруты (`apps/server/src/routes/agents.rs:55-57`):
- `POST /repos/{id}/tasks/{task_id}/execution-release` → `release_task_execution` (`agent_tasks.rs`), person-only.
- `POST /repos/{id}/tasks/{task_id}/execution-hold` → `hold_task_execution`, person-only.
- `POST /repos/{id}/repository-changes/{change_id}/execution-release` → `release_change_execution`, person-only.

Гвард: `if token_kind == "agent" { 403 "only a person may release/hold execution" }`. Person-only сохраняется.

Durable state: `repository_change.execution_release` (`'held'`/`'released'`) и `agent_task.execution_release`
(`crates/metadata/src/agent_task.rs`). `release_execution_for_change` ставит change в `'released'`; `hold_execution`
ставит task в `'held'` (переживает change release). **Метода hold для change нет** — это gap.

Change view (`apps/server/src/change_view.rs`, `GET /repos/{id}/changes/{change_id}/view`) уже отдаёт `tasks`,
`blockers` с `waiting_on`/`next_action`, `status`, `merge_requests`, `runs`. **Execution state там не отдаётся.**

Frontend (`web/src`): нет вызова `execution-release`/`execution-hold`; `RepoChangeViewPage.tsx` показывает acceptance,
`ReleaseExplanationCard` (read-only), product-process commands. `releaseTask` (`api.ts`) = отказ от claim.

## Решения

### D1. Read surface — расширить change view, не строить второй resolver

В ответ `GET .../view` добавляются поля из durable-состояния: change-level `execution_release`
(`held`/`released`) с `execution_release_at/by/reason`; per-task `execution_release` и `effective_execution_release`
(= `held`, если change held ИЛИ task held, иначе `released`). Adoption/принятие выводятся из существующих полей
(`spec_change_id`, наличие задач, `status`), а не из нового запроса. `blockers`/`next_action` берутся как есть.
Frontend не вычисляет eligibility повторно — только отображает.

### D2. Change-level hold — минимальный backend-метод и маршрут

Добавляется `hold_execution_for_change(repository_change_id, repo_id, actor, reason)` в
`crates/metadata/src/agent_task.rs` (UPDATE `repository_change SET execution_release='held', ...`), и маршрут
`POST /repos/{id}/repository-changes/{change_id}/execution-hold` в `routes/agents.rs` + handler в `agent_tasks.rs`,
person-only по тому же гварду. Семантика: change hold сильнее task release; change release не снимает task hold.

### D3. Person-only — переиспользуем существующий гвард

Никакой новой авторизации. Agent-токен получает 403 на всех четырёх действиях, как сейчас. UI показывает действие
только авторизованному человеку; agent/unauthorized получает отказ от backend (не прячем за UI-логикой).

### D4. UI — карточка Execution Control

`web/src/components/change/ExecutionControlCard.tsx` на `RepoChangeViewPage`. Показывает: принят ли change, adoption,
held/released (change и effective), число задач, какие задачи станут выполнимыми после release (по `open`/`blocked`
и зависимостям), действующие блокеры, причину hold, доступное действие. Кнопки: change Hold/Release, per-task
Release/Hold. Перед release — предупреждение, что действие разрешает исполнение и при соответствующей конфигурации
может привести к автоматическому dispatch.

### D5. Инварианты и «не предполагать eligible»

Effective state показывается как есть: `held`/`released`/неизвестно. Неизвестное состояние не рисуется как
«eligible». Change release не снимает task hold; task release не обходит change hold; dependencies продолжают
блокировать (UI показывает `blocked_reason: dependencies`). Frontend не пересчитывает eligibility — только выводит
серверные поля и `blockers`.

### D6. Ошибки

403 → «нужны права владельца»; конфликт состояния (409) → показать актуальное состояние из повторного GET; сеть →
ошибка без изменения отображаемого состояния (не показывать ложный `released`). После успешного действия — повторный
GET change view, чтобы состояние и блокеры были durable, а не оптимистичными.

### D7. Bootstrap этого change

Само исправление проходит OpenSpec lifecycle. После adoption его задачи будут `held`; UI для release ещё не
развёрнут. Поэтому — **однократный person-only REST release** владельцем из его авторизованной браузерной сессии:
`POST /repos/b55623ed-10b1-414b-8985-3f8da06df039/repository-changes/<execution-control-ui change_id>/execution-release`.
Токен пользователя агенту не передаётся, `token_kind` не обходится, БД вручную не меняется. Перед release —
подтвердить отсутствие непредусмотренного managed dispatch.
