# Gate B0 — подготовка доверенной проверки

Дата: 2026-12-04. Владелец принял вариант №1 по allowlist и выполнил перезапуск. Gate B1/B2
**NOT RUN**. B0.3/B0.4 PASS; B0.5 BLOCKED по credential controller'а.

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
`localhost:5000/eap/showcase-validator@sha256:b07d31a0b55ed55a2e3fe57995a0d81ab1d954edf463ef73eb9fe2f0bac1085c`.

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

## B0.5 Managed execution — BLOCKED

Задача `eb7de815-76c1-4787-a10b-d777e8c9980d` (нейтральная, тег `coding`) создана в демо-репозитории,
developer-binding выдан. Controller её не взял: task остаётся `open`, agent run не создан.

Наблюдённая причина: platform token из deployment secret `agent-controller-token` отклоняется
платформой (`invalid credentials`), а sweep controller'а после перезапуска писал
`error sending request` к `/managed-job-intents/undispatched-tasks` и после восстановления связи
задачу так и не предложил. Controller использует `APP_AGENT_CONTROLLER_TOKEN` из этого secret;
без ротации credential и перезапуска controller (shared runtime) managed-путь не проверить.

Ранее высказанная гипотеза про single-repository worker неверна: controller подставляет
`repository_url` из checkout конкретной задачи, а не только из `APP_WORKER_REPOSITORY_URL`.
Точная причина — невалидный controller credential / отсутствие успешного sweep; исправление
требует отдельного решения владельца.

## Таблица B0

| Шаг | Статус | Доказательство |
|---|---|---|
| B0.1 документы | PASS | runbook, owner decision, очистка evidence |
| B0.2 оракул | PASS | 4 случая, без `cfg(test)`, полный `4 passed` |
| B0.3 image/allowlist | PASS | digest `b07d31…`, Job прошёл, allowlist применён, чужой образ отклонён |
| B0.4 behavior gate | PASS | execution `cf3b1ad2…`, Job `agent-validate-cf3b…`, check failure, GATE_BLOCKED |
| B0.5 managed | BLOCKED | task `eb7de815…` open; controller token `invalid credentials` |

## STOP

**STOP: Owner Gate B0 Review.** B0.3/B0.4 закрыты, B0.5 требует решения по controller credential.
Gate B1 не начинать до решения владельца; PR #8 draft, не слит.
