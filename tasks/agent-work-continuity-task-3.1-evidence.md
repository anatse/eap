# Task 3.1 (REQ-AWC-010): evidence из реального сквозного прогона

Дата: 2026-09-17. Задача `ad557e16-6e1f-41b9-aaa6-3a9ab7ba3cd0`, repository_change `919ebadf-2aae-4228-938b-507b1207e0ea`.
Вариант доказательства — C (гибрид), согласован с пользователем в `tasks/agent-work-continuity-task-3.1-plan.md`.

## Что было реально сделано (не смоделировано)

1. **Живой сервер и живой `agent-controller` как два реальных процесса**, против одной и той же реальной Postgres/Kafka/minikube-кластера. `apps/server` пришлось пересобрать и перезапустить (см. «Находка 3»), т.к. работавший процесс стартовал до мержа `cb63c3321` и физически не имел REST-роутов `/external-operations/*`.
2. **RUN A** (`2fa37246-804c-476a-b43f-dfe1e3c115d5`, repo `test-spec` = `79bb8a02-4429-4e81-9698-3f0c18fb3ec8`):
   - записала намерение внешней операции (`POST /external-operations`), реально вызвала локальный HTTP-респондер (`demo`-скрипт, отдельный процесс), записала `mark_submitted` с настоящими `external_job_id`/`provenance` из ответа;
   - сохранила реальный checkpoint (`427cc255-e3aa-47cb-93e2-d9be958d78ae`) через BlobStore (MinIO), с одним обязательным артефактом;
   - встала в `wait` (`AgentRunStatus::WaitingExternal`).
3. **Реальное уничтожение среды**: в namespace `ci-jobs` реального minikube-кластера был реально продиспетчен под `run-a-environment-2fa37246` (image `alpine`), затем реально удалён (`kubectl delete pod`) во время ожидания.
4. **Реальный отказ внешней системы**: HTTP-респондер был реально убит (`kill -9`) до первой сверки. Живой `agent-controller` (после моей же доработки — см. «Находка 1») реально попытался его опросить, получил настоящую сетевую ошибку (`connection refused`), и RUN A реально перешла в `status: failed`, `outcome: external_operation_unresolved`, с текстом настоящей ошибки в `summary`.
5. **Реальное холодное восстановление**: `POST .../checkpoints/{id}/request-recovery` опубликовал реальное outbox-событие в Kafka-топик `agent-checkpoint-recovery`. Живой `agent-controller`-процесс (отдельный от того, что сохранял checkpoint, без памяти прежней сессии) реально его прочитал, вызвал `resume_checkpoint`, атомарно захватил задачу, восстановил git-дерево из настоящих BlobStore-артефактов, выдал новый одноразовый grant через Kubernetes Secret и реально продиспетчил Job (`agent-recovery-79bb8a02-...`) с уже существующим worker-образом `demo/continuity-worker` (`localhost/egp-continuity-worker@sha256:08fc5dcf5...`).
6. **Реальный воркер реально отчитался**: под `agent-recovery-79bb8a02-...` реально выполнился, его лог: `reported completion for run fef95cc3-... from checkpoint 427cc255-...`. Новый run (`fef95cc3-aacc-4119-87fd-7955569a36bb`, `parent_run_id = 2fa37246-...`) перешёл в `status: completed`, `outcome: worker_reported_completion` — то есть завершение НЕ выведено из самого факта успешного выхода Job (`RecoveryJobAction::worker_outcome_missing`'s own guard was never triggered because the worker really did report).
7. **Реальная ревокация старого доступа**: повторный запрос токеном RUN A после восстановления вернул `invalid credentials`.
8. **Реальный MR с трассировкой обеих попыток**: `38915bb3-69f4-4e60-b9a3-930edf3bb49e` (repo `test-spec`), ветка `agent/continuation/fef95cc3-...` → `master`, описание явно называет оба run id.
9. **Реальная секретная очистка**: `agent-controller` реально удалил Kubernetes Secret после терминального run'а (лог: `recovery Secret deleted after terminal run`).

## Находки (реальные дефекты, найденные именно этим прогоном)

### Находка 1 — `reconcile_external_operations` никогда не запускался
`apps/agent-controller`'s `run_event_loop` каждый тик вызывал только `kubernetes.recovery_jobs(...)`; `reconcile_external_operations` (готовый с задачи 2.6) нигде не вызывался. Без вызова ни одна операция, ушедшая в `WaitingExternal`, никогда не сверялась бы сама. **Исправлено**: тик теперь также вызывает `reconcile_external_operations`, если задан `APP_AGENT_CONTROLLER_EXTERNAL_ENDPOINT` (env-gated, тот же паттерн, что у `task_client`/`profile_catalog`). См. `apps/agent-controller/src/lib.rs`.

### Находка 2 — `resume_checkpoint` не мог забрать задачу после настоящего краха
`UPDATE agent_task ... WHERE status = 'open'` — но при реальном крахе задача остаётся `in_progress` под мёртвым run и сама никогда не возвращается в `open` (нет liveness-детектора). Это значит: **холодное восстановление после настоящего краха было структурно невозможно** без ручного `release_task` — то есть без человека, что прямо противоречит REQ-AWC-002 и самому сценарию 3.1 («без подсказки человека»). Я обошла это вручную (`release_task`) при первой попытке — обход, а не рабочее поведение. **Исправлено**: `WHERE status IN ('open', 'in_progress')` — безопасно, т.к. `task_id` здесь всегда собственная задача проверяемого checkpoint (сверено с `agent_task_id` старого run при создании checkpoint). См. `apps/server/src/agent_checkpoints.rs`.

### Находка 3 (окружение, не код) — живой сервер отставал от смёрженного кода
Работавший процесс `apps/server` был запущен до мержа `cb63c3321` и не имел REST-роутов `/external-operations/*`. Потребовался пересбор+перезапуск (с согласия пользователя) и применение миграции 0115 (упёрлось в checksum-конфликт 0114 из-за ручного портирования при рескью — `clearCheckSums`, плюс `ALTER TABLE databasechangelog REPLICA IDENTITY FULL`, т.к. таблица участвует в логической репликации `region_b_pub`). Разовая операционная накладка, не дефект кода — фиксирую, т.к. другой агент может наткнуться на то же самое.

### Открытый вопрос — НЕ исправлено, требует решения человека
`agent_controller_core::ExternalOperation::reconcile`'s doc comment утверждает: *"`Unknown` is deliberately not retryable: the response may have been lost after the provider committed the side effect."* На практике текущий код на **любой** `ReconcileResult::Unknown` (включая обычную сетевую ошибку при попытке сверки/GET, не только при первичном submit) сразу переводит операцию в `Blocked` и проваливает ожидающий run — несмотря на то, что REST-обработчик (`reconcile_result`) и схема БД (`reconcile_attempts`/`next_reconcile_at`/`reconcile_deadline_at`) явно рассчитаны на **ограниченные повторы с backoff** (ветка `RetryWithSameDedupKey` реально никогда не достигается для этого случая — только для повторного `NotFound`, когда статус уже `Unknown`). design.md's D3 говорит: "если умеет искать операцию — сначала сверка" (подразумевая несколько попыток), но код блокирует с первой же сетевой неудачи. Я **не стала** менять эту логику сама — она явно и сознательно задокументирована как "deliberately not retryable", и я не уверена, что понимаю всю историю этого решения (риск задвоения side-эффекта при слепом ретрае submit — другое дело, а не при ретрае read-only reconcile-запроса). Выношу на решение: должен ли `Unknown` от **самого reconcile-запроса** (не от submit) допускать ограниченный retry перед `Block`?

## Реальные артефакты
- MR (test-spec): `38915bb3-69f4-4e60-b9a3-930edf3bb49e`
- Checkpoint: `427cc255-e3aa-47cb-93e2-d9be958d78ae`
- RUN A (провалившийся): `2fa37246-804c-476a-b43f-dfe1e3c115d5`
- Continuation run (успешный): `fef95cc3-aacc-4119-87fd-7955569a36bb`
- K8s Job: `agent-recovery-79bb8a02-4429-4e81-9698-3f0c18f-d40d67110bc6a75b` (`Complete`, лог сохранён выше)
