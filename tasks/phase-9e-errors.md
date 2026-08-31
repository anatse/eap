# Phase 9e — ошибки и ограничения, найденные при проверке

Этот файл отделяет реальные результаты диагностики от успешного сценария.
Коммиты в рамках проверки не создавались.

## Ошибки демонстрационного сценария, исправленные в процессе

1. В первом прогоне `adopt_spec_change` вернул `not authorized to write this
   System`. Причина — тестовый PAT был ограничен двумя репозиториями, а
   системная операция требует права `Write` на ресурс System. Это корректное
   срабатывание ACL, а не ошибка сервера. Сценарий изменён: агентский grant
   для системного workflow выпускается без repo-scope, а доступ к конкретным
   репозиториям всё равно проверяется на каждом вызове.
   Доказательство: `demo/evidence/phase9e-live-20260829/04-adoption.json`.

2. Во втором прогоне проверка сценария ожидала базовый идентификатор
   требования `REQ-TRACE-SESSION-001`, хотя `get_change_trace` по контракту
   возвращает требования именно из дельты OpenSpec change — в данном тесте
   это `REQ-TRACE-SESSION-002`. Это была ошибка проверки сценария; ответ
   сервера содержал корректную дельту и все связи.
   Доказательство: `demo/evidence/phase9e-live-20260829-3/08-trace-after-artifacts.json`.

## Ошибки полного тестового запуска сервера

`cargo test -p server -- --nocapture` был запущен на полном наборе из 435
тестов. Большинство тестов прошло, но набор не был доведён до финального
summary из-за зависших фоновых consumer-проверок и остановлен после
диагностики. Зафиксированные падения:

- `architecture_dialect_adapter::tests::a_real_wasm_adapter_and_the_builtin_properties_dialect_agree_on_a_real_env_file` — fixture содержит только `VITE_*` ключи, а тест ожидает другой известный ключ;
- `audit::tests::every_domain_event_topic_produces_an_audit_row` — не дождался строки `audit_event` для `repository-updated`;
- `tests::admin_journey_provision_org_onboard_protect_fork_and_audit` — не обнаружил push в audit log;
- `tests::webhook_delivery_dead_letters_after_exhausting_retries_when_receiver_always_fails` — Kafka consumer получил `PollExceeded`.

Эти падения не относятся к коду 9e. Целевой тест записи метаданных агента
после миграции прошёл отдельно:

```text
test tests::mcp_write_tools_record_caller_supplied_model_id_and_prompt_hash_and_the_real_session_id ... ok
```

## Повторная проверка 2026-08-30

Четыре ранее зафиксированных случая проверены адресно после обновления
окружения и кода:

- `architecture_dialect_adapter::tests::a_real_wasm_adapter_and_the_builtin_properties_dialect_agree_on_a_real_env_file` — исправлена устаревшая проверка ключа fixture: в реальном `web/.env.development` используется `VITE_KEYCLOAK_CLIENT_ID`; тест прошёл;
- `audit::tests::every_domain_event_topic_produces_an_audit_row` — прошёл;
- `tests::admin_journey_provision_org_onboard_protect_fork_and_audit` — прошёл;
- `tests::webhook_delivery_dead_letters_after_exhausting_retries_when_receiver_always_fails` — прошёл.

Повторный полный запуск с `--test-threads=4` дал положительные результаты по
видимым проверкам, но не завершился итоговым summary: остановился на
долгом ресурсоёмком тестовом процессе без нового падения. Поэтому это не
считается доказательством полного зелёного набора; адресные результаты выше
считаются подтверждёнными.

## Итог

Исправленный live-сценарий `demo/scenario_phase9e_traceability.sh` прошёл
13/13 проверок. Финальные доказательства находятся в
`demo/evidence/phase9e-live-20260829-5/`.

## Повторная проверка PT-5 2026-08-31

Во время реализации возврата feedback были найдены и исправлены ошибки
демо-обвязки:

1. После пересборки сервера первый запуск использовал старый release-бинарник,
   в котором не было `create_context_pack` в allowlist Agent Run. Это не ошибка
   API; после пересборки сценарий получил правильный набор MCP-инструментов.
2. Первый вариант polling отправлял MCP-only child PAT в REST endpoint, который
   принимает Keycloak JWT. Ответ был `401`, хотя события уже были сохранены.
   Polling переведён на owner JWT с сохранением repository ACL-проверки.
3. Длинный сценарий упирался в subject rate limit MCP. Вызовы получили bounded
   retry по `retry_after_seconds`; это сделало прогон воспроизводимым, но
   увеличило его длительность.
4. Из-за этого же ожидания истекал owner JWT перед ACL и feedback REST-чтением.
   В сценарий добавлено обновление токена непосредственно перед длительными
   проверками.

После исправлений `demo/scenario_phase9e_traceability.sh` завершился с
результатом **17/17**. Артефакты: `demo/evidence/phase9e-feedback-verified-6/`.
Проверены две durable-записи (`check-run-completed` и `review-submitted`),
переход `waiting_feedback`, resume, Agent Activity и ACL-фильтрация.

При переходе к полному correction loop первый расширенный прогон остановился
на корректной ошибке `repository ... has no immutable snapshot baseline`.
Сценарий не создавал snapshot до workspace. Добавлен явный POST snapshot
перед созданием workspace; после этого повторный прогон завершился **22/22**.
Его артефакты находятся в `demo/evidence/phase9e-correction-loop-verified-2/`.
