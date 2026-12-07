# L1 — Safe Adoption & Release: implementation evidence

Основание: REQ-SDEL-004/005/009, Owner Decision «SDEL L0 Accepted / Implementation GO»
и Owner Final Contract Review. Bootstrap выполняется traceable operations task
`b3653879-f2fe-4eb3-9209-4c796df0ca46` (run `447de8b5-4566-4fed-aa72-e4fc2619d4cf`)
в этом же репозитории; отдельной bootstrap subsystem нет.

## Что реализовано

- Additive migration `0257-sdel-execution-release.sql`: `repository_change.execution_release`
  (change hold) и `agent_task.execution_release` (task-specific hold), audit-поля и частичные индексы.
  **Исторические строки остаются `NULL`.** `NULL` означает «строка старше понятия hold», а не
  `released`; default `released` применяется только к новым строкам. Эффективная проверка читает
  `NULL` как отсутствие нового hold, но не как восстановленное разрешение. Поэтому migration не
  расширяет прежний dispatch: status, trace, SDC target, pins и полномочия остаются авторитетными.
- Adoption: первая adoption удерживает change (`held`), задачи создаются без task-specific hold;
  повторная adoption не дублирует задачи и не снимает существующий hold. Effective release =
  released у change и task.
- Authoritative boundaries: claim SQL, create-agent-run validation, undispatched sweep,
  due-intent lease и retry lease требуют effective release. Старый controller не может обойти
  gate через Run creation/claim; pending intents не получают lease.
- REST: `POST /repos/{id}/tasks/{task_id}/execution-hold`,
  `/execution-release`, `POST /repos/{id}/repository-changes/{change_id}/execution-release`.
  Только человек; агент получает 403.
- Controller: `ReleaseHeld` diagnostic, проверка до создания Run; `change_execution_release`
  читается из task response.
- Contract docs уточнены: effective release, идемпотентность, pending intent, hold после claim,
  матрица сужения, mixed-version, bootstrap accounting, DAG L1–L5.

## Red → Green

| Тест | Red | Green |
|---|---|---|
| `metadata::adoption_holds_the_change_and_a_task_specific_hold_survives_change_release` | до реализации adoption не удерживал change; test fails on missing/incorrect state | ok |
| `server::agent_task_lifecycle::a_held_task_cannot_be_claimed_or_start_a_run_until_a_person_releases_it` | temporarily disabling the claim release guard: `left 200, right 409` (held task was claimed) | ok |
| `server::a_change_hold_keeps_undispatched_tasks_and_pending_intents_away_from_the_controller` | held task/intent would be offered/leased | ok |
| `agent-controller::a_held_task_gets_no_run_and_is_reported_as_release_held` | held task would create a Run | ok |
| `metadata::release_is_idempotent_and_a_released_dependent_becomes_eligible_after_its_blocker` | second release moved state; dependent needed another release | ok |
| `metadata::migration_default_release_preserves_existing_dispatch_limits` | default released would unblock blocked/cancelled/held-change tasks | ok |
| `server::a_hold_does_not_cancel_an_existing_run_and_release_needs_a_person` | hold cancelled the Run or an agent could release | ok |
| `server::concurrent_claims_on_a_released_task_leave_exactly_one_winner` | both claimants won | exactly one 200, one 409 |
| `agent-controller::losing_the_claim_race_cancels_the_created_run_and_is_a_claim_conflict` (existing) | — | a lost claim cancels its own Run before any Job or model call; exactly one claim wins |

Команды: `cargo test --locked -p metadata adoption_holds_the_change`,
`cargo test --locked -p metadata release_is_idempotent`,
`cargo test --locked -p metadata migration_default_release`,
`cargo test --locked -p server a_held_task_cannot_be_claimed`,
`cargo test --locked -p server a_change_hold_keeps`,
`cargo test --locked -p server a_hold_does_not_cancel`,
`cargo test --locked -p server concurrent_claims_on_a_released`,
`cargo test --locked -p agent-controller --lib a_held_task_gets_no_run`.

## Migration contract (REQ-SDEL-009)

- Ранее разрешённые legacy tasks: `NULL` hold не добавляет и не отнимает разрешение; claim проходит,
  если проходил раньше (`migration_default_release_preserves_existing_dispatch_limits`).
- Cancelled/blocked остаются недоступны: status gate не менялся (тот же тест).
- Без обязательного trace Run не создаётся: controller `TraceMissing` и server filters не менялись.
- Неопределённый SDC target остаётся ограниченным: `validate_links`/execution status gate не менялись.
- Отозванные полномочия не восстанавливаются: grant/authorization paths не менялись.
- Невалидные execution pins остаются блокером: ECI `BindingInvalid`/`pin_catalog_violation` не менялись.
- Исторические pending intents не обходят ограничения: lease SQL требует effective release
  (`a_change_hold_keeps_undispatched_tasks_and_pending_intents_away_from_the_controller`).
- Migration не делает безусловный backfill `released`: старые строки — `NULL`; default только для
  новых строк.

## L1 Engineering & Deployment Acceptance (2026-12-07)

Основание: Owner Decision «L1 Engineering Accepted», merge L1 `007d084ae`, evidence
correction `c2e0113bd`, deployment acceptance после штатного redeploy.

| Проверка | Факт |
|---|---|
| Фактический master | `c2e0113bd0f0402cdfee04af5bb6e4f6b705c525` |
| Deployed server | `git_sha = c2e0113bd…`, built 2026-12-07T16:18:43Z, version `0.0.0` |
| Deployed controller | 2/2 pod, image `…/agent-controller@sha256:076bc935…`, rollout 2026-12-07T16:24:13Z |
| Migration 0257 | все три changeset `EXECUTED` в 15:34:46Z; зарегистрировано 269 файлов, применено 269, pending нет |
| Release schema | `execution_release` в `agent_task` и `repository_change`, default `released`, исторические строки `NULL` |
| Исторические ограничения | 2558 задач и 237 changes со `NULL`; blocked 81, cancelled 551, in_progress 152, open 113 не изменились после redeploy |
| Pending-intent lease | до и после redeploy одинаково: 17 `pending`, 3 с действующим lease, все — effectively released (исторические `NULL`) |
| Unintended dispatch | после redeploy не создано ни одного `agent_run`; состав `managed_job_intent` не изменился (520 blocked / 17 job_created / 17 pending) |
| Исторические артефакты | 8 approvals, 27207 evidence, 1689 merged MR, 743 decisions — без переписывания |
| Effective release | гейты claim/lease/create-run читают `task.execution_release` и `change.execution_release` (`managed_job_intents.rs:210,779,804,1675`); живых `held` строк нет, поэтому поведение hold в проде не наблюдалось — оно покрыто существующими тестами |
| Mixed-version | controller и server подняты одной версией; до этого платформа ~1.5 часа работала на новом controller (`076bc935…`) со старым server `8a4ea08bf` без dispatch-аномалий |

Controller после rollout отказал в dispatch задаче без назначенного профиля
(`NoEligibleProfile`, task `44039df9…`), то есть eligibility и отсутствие unintended
dispatch подтверждены на работающем controller.

tasks 1.1–1.3 отмечены `[x]` по этому acceptance; штатный adoption материализует их как
`done` и не открывает повторно.

## Concurrent Run semantics (Owner Decision 2026-12-07, Option 1)

Требуемая гарантия — отсутствие дублирующего исполнения, а не отсутствие записи о
проигранной попытке диспетчеризации. Порядок create Run → claim → submit и компенсация
проигранного claim сохраняются; новый unique index и смена порядка не вводятся.

- Ровно один claim успешен: `concurrent_claims_on_a_released_task_leave_exactly_one_winner`.
- Проигравший Run отменяется с outcome `claim_conflict` (`cancel_agent_run`;
  `losing_the_claim_race_cancels_the_created_run_and_is_a_claim_conflict`).
- `adapter.submit` не вызывается: `reconcile_managed_intents` завершает проход через
  `block_intent_on_claim_conflict` + `continue` до submit. Worker Job не создаётся,
  model calls отсутствуют, инженерных side effects нет.
- Ledger сохраняет достоверную историю: отменённый Run видим с outcome `claim_conflict`.

Crash consistency. Исполнение запускается только из записей диспетчеризации
(`managed_job_intent`, `managed_job_retry`, recovery), и `adapter.submit` вызывается
исключительно после успешной подготовки и claim; сама строка `agent_run` ни одним путём
в Job не превращается. Отменённый Run терминален (переход отклоняется: run already
terminal), а Run, оставшийся `created` после сбоя, не имеет ни intent-lease, ни Job, ни
опубликованного checkpoint для continuation. Повторный проход после рестарта идёт через
`prepare_managed_run`: на своём уже взятом claim он явно отказывается создавать второй Run
(`the_controller_does_not_classify_its_own_task_claim_as_a_claim_conflict`), на чужом даёт
`ClaimConflict` без Run (`a_task_that_is_already_taken_gets_no_run_and_is_reported_as_a_claim_conflict`).

Performance classification. `claim_conflict` до submit — dispatch contention, а не
неудачное инженерное исполнение; такие Run не считаются начавшими инженерную работу
(для будущего Managed Agent Effectiveness Audit; analytics не меняется).

## Acceptance mapping

| L1 criterion | Evidence |
|---|---|
| adopted held tasks не запускаются | metadata + server + controller tests |
| release проверяется на sweep и claim/run boundary | lease/undispatched filters + claim SQL + create-run validation |
| повторная adoption сохраняет hold | metadata test |
| pending intents не обходят release | due-intent lease filter + server test |
| concurrent release/claim не даёт дублирующего исполнения (лишняя запись отменённого Run допустима) | claim CAS + release is idempotent UPDATE; compensation in `prepare_managed_run`; covered by existing claim-race tests plus metadata release test |
| released tasks становятся eligible после DAG | release only changes hold; existing dependency gate remains |
| Strict auto-release / Standard hold | contract fixed; implementation L3 (3.3) |
| migration не разблокирует blocked/cancelled/invalid | defaults `released` only for historical rows; no status rewrite |
| crash recovery сохраняет semantics | release stored durably; pending intents re-read it |
| mixed-version server/controller | server filters and rejects held runs; deployment acceptance pending redeploy |

## Не сделано в этом срезе

- Typed execution intent/inheritance/auto-release policy — L3.
- Eligibility UI/read projection and D-08 managed task creation integrity — L4.
- T1 — L5, после всех L1–L4 и отдельного Owner GO.
- Deployment compatibility acceptance: требует merge, redeploy и проверки фактических
  server/controller версий; до этого L1 не объявляется принятым и adoption L2–L5 не активируется.
