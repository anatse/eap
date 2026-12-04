# BLOCKER — managed approval → resume не доводит задачу до Job

Статус: **OPEN / BLOCKED**. Дата: 2026-12-04. Severity: high для managed-сценария.
Отдельная запись для последующего устранения; в PR #8 код платформы не меняется.

## Симптом

После human approval исходного `propose_file_change` и `resume_checkpoint` создан continuation
run, но Kubernetes Job для него не появился. `request-recovery` принят платформой и событие
отправлено, однако controller не создал Job и не записал recovery-событий в лог. Managed-задача
осталась незавершённой.

## Воспроизведение (фактические объекты)

1. Task `fa371b18-d727-4b54-9e3e-e923155de6ab`.
2. Job Intent `ea02dbc9-4bfa-4c25-bc30-5a5ac5dfd99f`, state `job_created`.
3. Agent Run `1cb52858-6b80-474f-9b0e-bde047ef3ecb`; policy evaluation
   `c0ff9869-0224-40fc-8af3-3d9087b307c1` (`escalate/HIGH`); run `waiting_human`.
4. Human approval `2a3d743b-bd89-4bd2-abf4-283612604206` (run/evaluation/facts_hash).
5. `resume_checkpoint` для checkpoint `37d854e2-d47e-4b7d-ada1-ba5a4cb87cfa` →
   continuation run `de75a4c3-b4e6-4f86-80d9-8c7eba75045c`, status `created`.
6. `request-recovery` → outbox `6657646a-24fd-4f9a-ad3a-d4e5457f2251`,
   topic `agent-checkpoint-recovery`, `sent_at` установлен.
7. Наблюдение >2 минут: Job нет, recovery-логов controller нет.

## Ожидаемое / фактическое

| Ожидание по контракту managed execution | Фактически |
|---|---|
| continuation run получает исполнение штатным механизмом | Job не создан, run `created` |
| recovery event обрабатывается consumer'ом | событие отправлено, обработки/логов нет |
| approval относится к разрешённой операции по контракту | approval привязан к исходному run/evaluation; continuation своей evaluation/approval не имеет |
| задача доходит до terminal result | задача `in_progress`, результата нет |

## Что установлено, а что гипотеза

**Установлено:** approval записан и привязан к исходному run/evaluation/facts_hash;
`resume_checkpoint` создаёт continuation run; `request-recovery` создаёт отправленное outbox-событие;
Job для continuation не создан в окне наблюдения; controller не записал recovery-логов.

**Не установлено:** почему recovery-событие не обработано (доставка, consumer, фильтр, ошибка без
лога), и должен ли `resume_checkpoint` сам создавать Job для managed run. Это архитектурные
гипотезы; выдавать их за доказанную первопричину нельзя.

**Не подтверждено экспериментально:** бесконечный цикл повторных approval. Привязка approval к
run/evaluation делает такой цикл возможным при новом run ID, но это следствие контракта, а не
наблюдавшийся факт.

## Влияние

- managed coding execution нельзя считать доступным для Proof-Driven Delivery;
- B0.5 не PASS, Gate B1 полного многоагентного сценария — NO GO;
- оператор видит «recovery requested», но не видит продолжения; это скрывает блокер.

## Границы исправления

Не менять в рамках PR #8: runtime, controller, scheduler, recovery mechanism, risk policy,
credential, approval вручную. Не создавать дополнительные continuation runs и не обходить
human approval. Новая попытка допустима только после решения владельца/исправления контракта.

## Предлагаемая область исправления (не реализовано)

- определить нормативный контракт: Approval → Continuation (переносится ли approval, при каких
  facts_hash/operation; когда требуется новое одобрение);
- проверить dispatch continuation run в controller: кто создаёт Job, какие условия/фильтры;
- проверить доставку/обработку `agent-checkpoint-recovery`, включая retry/DLQ и логирование;
- при необходимости — отдельный продуктовый change/ADR, не в PR #8.

## Критерии закрытия проблемы

1. Для разрешённой операции после resume создаётся Job (или документировано, что approval
   переносится/не переносится и почему).
2. Recovery event обрабатывается наблюдаемо: лог/статус/retry или DLQ.
3. Continuation run доходит до terminal result с точным SHA результата.
4. Approval не переносится вручную и не обходит политику.
5. История исходного и continuation run сохранена, причина повторного approval (если есть)
   объяснена контрактом, а не новым run ID.
6. Повторная managed-задача с нейтральным тестом завершается успешно и результат проверяем.

## Ссылки

- `final-engineering-review.md` — итог испытания;
- `product-findings.md` — F-01…F-03;
- `gate-b0-report.md` — фактическая последовательность B0.5;
- `evidence-index.md` — идентификаторы.

Владельцу: решить, открывать ли отдельный продуктовый change/ADR для этого блокера. В PR #8
исправление не выполняется.
