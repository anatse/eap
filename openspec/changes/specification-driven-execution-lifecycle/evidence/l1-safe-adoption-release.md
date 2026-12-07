# L1 — Safe Adoption & Release: implementation evidence

Основание: REQ-SDEL-004/005/009, Owner Decision «SDEL L0 Accepted / Implementation GO»
и Owner Final Contract Review. Bootstrap выполняется traceable operations task
`b3653879-f2fe-4eb3-9209-4c796df0ca46` (run `447de8b5-4566-4fed-aa72-e4fc2619d4cf`)
в этом же репозитории; отдельной bootstrap subsystem нет.

## Что реализовано

- Additive migration `0257-sdel-execution-release.sql`: `repository_change.execution_release`
  (change hold) и `agent_task.execution_release` (task-specific hold), audit-поля и частичные индексы.
  Исторические строки получают `released`, поэтому migration не разблокирует и не блокирует
  ранее разрешённые пути.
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

Команды: `cargo test --locked -p metadata adoption_holds_the_change`,
`cargo test --locked -p server a_held_task_cannot_be_claimed`,
`cargo test --locked -p server a_change_hold_keeps`,
`cargo test --locked -p agent-controller --lib a_held_task_gets_no_run`.

## Acceptance mapping

| L1 criterion | Evidence |
|---|---|
| adopted held tasks не запускаются | metadata + server + controller tests |
| release проверяется на sweep и claim/run boundary | lease/undispatched filters + claim SQL + create-run validation |
| повторная adoption сохраняет hold | metadata test |
| pending intents не обходят release | due-intent lease filter + server test |
| concurrent release/claim не создаёт дублирующий Run | claim CAS + release is idempotent UPDATE; covered by existing claim-race tests plus metadata release test |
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
