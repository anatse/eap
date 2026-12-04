# Gate B0 — подготовка доверенной проверки

Дата: 2026-12-04. Владелец принял вариант №1 по allowlist и выполнил перезапуск. Gate B1/B2
**NOT RUN**. B0.3/B0.4 PASS; B0.5 BLOCKED на approval/resume lifecycle.

## Owner Gate B0

- B0.1/B0.2 приняты.
- Allowlist: точечно добавлен `showcase-validator` by digest; существующие образы сохранены,
  wildcard и отключение проверки не применялись.
- Перезапуск shared runtime выполнен владельцем; Gate B1/C не начаты.

## B0.1 Документы и публичность

Runbook обновлён, решение владельца записано, публичный evidence очищен от имён хостов,
namespace, runtime и локальных путей. Остались SHA, run/MR/check/task ID, digest и публичные пути.

## B0.2 Оракул

REQ-AUTH-001: истёкшая и давно истёкшая сессии отклоняются, текущая и далёкая будущая
принимаются; равенство времени не задаётся. Кандидат компилируется как библиотека **без**
`cfg(test)`, тест линкуется через `--extern`. Успех требует полного
`test result: ok. 4 passed; 0 failed`; `std::process::exit(0)` до завершения тестов не принимается.
Набор конечен и не доказывает корректность произвольного кандидата на всех входах.

## B0.3 Validation image и allowlist — PASS

Registry-qualified reference:
`eap/showcase-validator@sha256:b07d31a0b55ed55a2e3fe57995a0d81ab1d954edf463ef73eb9fe2f0bac1085c` (registry-qualified; host removed from the public copy).

Локальный image ID `sha256:945b…` — не digest манифеста; digest проверен в registry (`skopeo`) и
Kubernetes Job, который стартовал по digest и прошёл 4/4.

После перезапуска сервер использует обновлённый allowlist (проверено в environment процесса).
MCP-вызов `validate_proposed_change` с `docker.io/library/alpine:3.20` по-прежнему отклоняется:
`image "docker.io/library/alpine:3.20" is not on the configured validation image allowlist`.

Исходное значение allowlist и точный diff — в истории Gate B0; существующие четыре образа
сохранены, добавлен только один pinned. Rollback: восстановить `redeploy.conf` из backup и
перезапустить сервер.

## B0.4 Изоляция и поведенческий RED — PASS

Репозиторий `unclaimed/showcase-session-auth` (`d3b25498-a149-4f0c-a2bb-812f52cc2573`),
main `dae69aa…`, protected `main`, required `agent/validate`, verify.yaml target-ветки pinned by
digest, assignment профиля. Отрицательный MR `1f05a475-6a27-4fcd-b60e-7574881cdd3d`, кандидат
`7fe6487b43f4ebca8be0a221fe64e442de233ff7`.

Повторный прогон после перезапуска:

- validation execution `cf3b1ad2-cbb1-46a2-8f77-e1416f664427`, status `failed`, stage `terminal`;
- image в манифесте — `…showcase-validator@sha256:b07d31…`, Job
  `agent-validate-cf3b1ad2cbb146a28f77e1416f664427` реально запущен;
- компиляция успешна, 4 теста: `accepts_current_session` ok, `accepts_far_future_session` ok,
  `rejects_expired_session` FAILED, `rejects_long_expired_session` FAILED;
- Check Run `8fee30ef-f283-46ea-a12d-72f6153614ba` (`agent/validate`) — `failure`, причина —
  поведенческий тест, не allowlist;
- merge gate: `GATE_BLOCKED`, `required check(s) failing: agent/validate`.

Это поведенческий RED на точном SHA кандидата, а не отказ образа/инфраструктуры/компиляции.

## B0.5 Managed execution — BLOCKED на lifecycle approval/resume

Старая задача `eb7de815-…` отменена: у неё не было `repository_change_id`, intent падал с
`managed task has no repository change trace`. Создана одна нейтральная задача
`fa371b18-d727-4b54-9e3e-e923155de6ab` с operations change `00e07bc5-…`.

Что фактически произошло:

- controller sweep → intent `ea02dbc9-4bfa-4c25-bc30-5a5ac5dfd99f` (`job_created`);
- managed Agent Run `1cb52858-6b80-474f-9b0e-bde047ef3ecb`, профиль
  `openai-compatible-coding-worker` v70, модель `deepseek-v4.1-flash-1017`;
- Kubernetes Job `agent-managed-d3b25498-…-7a5ebfd63b7` реально запущен;
- `propose_file_change` дал policy evaluation `c0ff9869-0224-40fc-8af3-3d9087b307c1`
  (`escalate/HIGH`); run перешёл в `waiting_human`, Job завершился Error;
- владелец подтвердил именно эту evaluation: `agent_run_policy_approval`
  `2a3d743b-bd89-4bd2-abf4-283612604206`, `approved_by` — человек, привязка к run/evaluation;
- после approval выполнен `resume_checkpoint`:
  - создан continuation run `de75a4c3-b4e6-4f86-80d9-8c7eba75045c`, parent `1cb52858…`;
  - workspace commit `de5595823358dfcc316b09e3613a8306f6004a90`, grant `13a36306…`;
  - **Job для continuation run не создан**, run остался `created`;
- затем отправлен штатный `request-recovery` (событие `6657646a-24fd-4f9a-ad3a-d4e5457f2251`,
  topic `agent-checkpoint-recovery`, `sent_at` установлен); controller за 2+ минуты не создал
  Job и не записал recovery-событий в лог.

Итог: approval записан и привязан к исходному run, но **platform lifecycle approval → resume не
завершает managed-задачу**. Прямой `resume_checkpoint` создаёт continuation run без Job;
`request-recovery` принимается платформой, но controller не подхватывает его. Это блокирующий
дефект жизненного цикла для B0.5, а не ошибка credential или модели.

Approval не переносится на continuation run: у `de75a4c3…` нет собственной policy evaluation и
approval. Даже если Job появится, операция может потребовать нового human approval при новом run
ID; это нельзя обходить вручную.

## Таблица B0

| Шаг | Статус | Доказательство |
|---|---|---|
| B0.1 документы | PASS | runbook, owner decision, очистка evidence |
| B0.2 оракул | PASS | 4 случая, без `cfg(test)`, полный `4 passed` |
| B0.3 image/allowlist | PASS | digest `b07d31…`, Job прошёл, allowlist применён, чужой образ отклонён |
| B0.4 behavior gate | PASS | execution `cf3b1ad2…`, Job `agent-validate-cf3b…`, check failure, GATE_BLOCKED |
| B0.5 managed | BLOCKED | approval `2a3d743b…` записан; continuation `de75a4c3…` без Job; `request-recovery` не подхвачен |

## STOP

**STOP: Owner Gate B0 Final Review.** B0.3/B0.4 PASS; B0.5 BLOCKED на approval/resume lifecycle. Engineering NO GO для Gate B1. Gate B1/C не начинать; PR #8 draft, не слит.
