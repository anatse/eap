# Final engineering review — public agent showcase

Отдельная запись блокера: [`blocker-managed-approval-resume.md`](blocker-managed-approval-resume.md).

Дата: 2026-12-04. Испытание остановлено на Gate B0 с частичным результатом. Gate B1 и Gate C
первоначального многоагентного сценария **NOT RUN**. PR #8 остаётся Draft.

## 1. Первоначальная цель

Проверить воспроизводимый сценарий EAP: OpenSpec Requirement → Engineering Change → Tasks →
Agent Runs → Candidate Revision → Verification Evidence → Acceptance Gate, с двумя путями
исполнения (внешний MCP-агент и managed coding worker) и публично проверяемыми доказательствами.

## 2. Выполненные этапы

| Этап | Результат |
|---|---|
| Gate A — ревью PR #8, стенд, независимый оракул | ACCEPTED владельцем 2026-12-03 |
| B0.1 документы, очистка публичного evidence | PASS |
| B0.2 оракул: 4 случая, без `cfg(test)`, полный `4 passed` | PASS |
| B0.3 доверенный image и allowlist | PASS |
| B0.4 поведенческая проверка и merge gate | PASS — RED и `GATE_BLOCKED` получены |
| B0.5 managed execution | **BLOCKED** на approval → resume lifecycle |

## 3. Подтверждённые возможности

- платформа запускает validation Job на точном SHA кандидата и пишет Check Run;
- доверенный оракул внутри pinned-образа даёт поведенческий RED/GREEN, а не grep;
- merge gate блокирует приёмку по required check `agent/validate`;
- managed dispatch доводит задачу до intent, Agent Run и Kubernetes Job;
- policy escalation и human approval работают и сохраняются с привязкой к run/evaluation;
- `resume_checkpoint` создаёт continuation run с workspace и grant;
- `request-recovery` принимается платформой и регистрирует отправку события.

## 4. Невыполненные критерии

- успешное завершение managed coding-задачи;
- проверяемый результат managed-исполнителя;
- полный живой многоагентный сценарий (Gate B1);
- публичные материалы Gate C;
- полная денежная стоимость (в платформе нет заполненного `reported_cost_micros`).

## 5. Блокеры и ошибочные гипотезы

**Наблюдаемый блокер:** continuation run создан, но Kubernetes Job не появился; recovery-событие
отправлено, но продолжение не наблюдалось.

**Ошибочные гипотезы, снятые фактами:**

- «controller credential недействителен» — неверно. Токен проходит `Basic`-аутентификацию,
  `controller_token` считает его действующим; ошибка была в диагностике через `Bearer`.
- «controller — single-repository worker» — неверно. Controller подставляет checkout конкретной
  задачи.
- «задача не запускается из-за профиля» — неверно. Профиль выбран, intent/run/Job созданы.

**Установленная причина первой остановки:** у первой нейтральной задачи не было
`repository_change_id`.

**Неустановленная до конца причина:** почему после `resume_checkpoint`/`request-recovery`
controller не создал Job. Это архитектурная гипотеза (доставка/обработка recovery или отсутствие
триггера), а не доказанная первопричина.

## 6. Фактическая последовательность managed execution

| Шаг | ID/факт |
|---|---|
| Task | `fa371b18-d727-4b54-9e3e-e923155de6ab` |
| Operations change | `00e07bc5-4fba-4dbe-a14e-1d1d6292e91d` |
| Job Intent | `ea02dbc9-4bfa-4c25-bc30-5a5ac5dfd99f`, state `job_created` |
| Agent Run | `1cb52858-6b80-474f-9b0e-bde047ef3ecb` |
| Profile / model | `openai-compatible-coding-worker` v70 / `deepseek-v4.1-flash-1017` |
| Kubernetes Job | создан, worker выполнил редактирование и `cargo test --lib sum_adds` (exit 0) |
| Policy evaluation | `c0ff9869-0224-40fc-8af3-3d9087b307c1`, `escalate/HIGH` |
| Run status | `waiting_human`; Job завершился Error |

Предложение: `src/lib.rs` (`sum` + unit-тест) и сгенерированный `Cargo.lock`; `src/auth` не
менялся.

## 7. Human approval

`agent_run_policy_approval` `2a3d743b-bd89-4bd2-abf4-283612604206`:
`agent_run_id = 1cb52858…`, `policy_evaluation_id = c0ff9869…`, `approved_by` — человек,
`approver_kind = human`, создан `2026-12-04 05:58:45`.

## 8. Continuation run

`resume_checkpoint` создал `de75a4c3-b4e6-4f86-80d9-8c7eba75045c`:
parent `1cb52858…`, workspace commit `de5595823358dfcc316b09e3613a8306f6004a90`,
grant `13a36306-14ca-41be-b881-fdcce12a1f28`, статус `created`. Approval к нему не привязан.

## 9. Recovery event

`request-recovery` создал outbox-событие
`6657646a-24fd-4f9a-ad3a-d4e5457f2251`, topic `agent-checkpoint-recovery`,
event key `1cb52858…:37d854e2…`, `sent_at` установлен `2026-12-04 05:59:39`.

## 10. Отсутствие Job

Наблюдение не менее 2 минут после `sent_at`: Kubernetes Job для continuation run не создан,
controller не записал recovery-событий в лог. Это ограниченное по времени наблюдение, не
доказательство вечного отсутствия.

## 11. Ограничения доказательств

- Оракул — конечный набор из 4 случаев; он не доказывает корректность произвольного кандидата и
  не гарантирует защиту от произвольной намеренной подделки.
- Полный многоагентный сценарий и видеоматериалы не получены.
- Денежная стоимость не рассчитана; доступны только токены/запуски.
- Причина отсутствия Job после recovery не установлена окончательно.
- Approval→resume проверен на одном continuation run; бесконечный цикл approvals
  экспериментально не подтверждён.

## 12. Итог

**Engineering NO GO для полного многоагентного сценария (Gate B1).** B0.5 не завершён; B1/C не
начинать. Публичный PR #8 остаётся Draft и не должен сливаться как доказательство успешного
живого сценария.

## 13. Закрытие контура

Continuation run `de75a4c3…` отменён, grant `13a36306…` отозван, task `fa371b18…` отменена,
negative MR `1f05a475…` закрыт без merge. Исходный run `1cb52858…` оставлен `waiting_human` как
история; его grant отозван, Job завершён. Новых Job/запусков нет. Approval, validation, check и
recovery records сохранены. Визуальные доказательства — `screenshots/`, ограничения — в
`evidence-index.md`.
