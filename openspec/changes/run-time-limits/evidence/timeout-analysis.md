# Разбор отказов прогона 4.1 (delivery-benchmark), 2026-11-14

Источник: `kubectl -n platform-dev get jobs/pods -o json`, `kubectl logs`, `get_agent_run`, ledger прогона
(37 событий `digest` = 37 run'ов), чтение кода контроллера и worker'а. Разбор выполнил Opus по запросу
пользователя, только чтение. Каждый run сопоставлен с Job по `AGENT_WORKER_AGENT_RUN_ID` в env шаблона.

## Итог по 24 слотам (последний run слота)

| Исход | Слотов | Слоты |
|---|---|---|
| `OOMKilled` на `cargo test -p server` (1Gi, ожидание 540–840 с, `last_progress=cpu`) | 11 | mro12×3, mar31\|2,3, mar41\|2,3, mar71\|2,3, peb15\|2,3 |
| `DeadlineExceeded`, полный срок 1800 с | 2 | mar71\|1, peb15\|1 |
| `DeadlineExceeded`, повтор с остатком срока 171–868 с | 8 | mar12\|1,3, mar31\|1, mar41\|1, mar69\|1,2,3, peb21\|2 |
| отказ модели: `unclear_task` (итог `needs_clarification`) | 2 | mar12\|2 и ещё один |
| отказ модели: `stuck` (итог `no_progress`) | 1 | peb21\|3 |

Принятых результатов 0, оценщик не запускался. Все 24 испытания остаются в знаменателе.

По всем 37 run'ам: 16 × exit 1 worker'а, 11 × `OOMKilled`, 10 × `DeadlineExceeded` (у них нет подов — их
удаляет Kubernetes).

## Механизм

- Срок Job = `requested.min(profile.deadline_seconds)`, у повтора — `min(profile, остаток active time
  цепочки)`; `backoffLimit: 0`.
- Контроллер сводит любую фазу `Failed` к `job_failed`; цепочка после него останавливается.
- Первая попытка падает на уровне модели (`test_not_red`, `plan_invalid`, `compile_error`, 502
  провайдера), повтор стартует с огрызком срока, тратит раунды и убивается посреди вызова. Пример:
  mar12|3, повтор получил 171 с, 9 вызовов модели (~1 credit), последний receipt `unknown`.
- Worker уже считает лимит команды по отсутствию прогресса, а не по стенному времени.
- Образ worker'а прогрет только для `-p agent-controller`; профиль держит 1 CPU / 1Gi.

## Не проверено

Совпадение `Cargo.lock`/`vendor` баз `dbm-v1-*` со снимком образа; суммарный credit по 37 run'ам; хвосты
двух полных `DeadlineExceeded`; причина трёх 502 провайдера. Одна строка таблицы («mar12\|2 и ещё один»)
требует точного списка из ledger при переносе в `4.1-baseline-v1.md`.
