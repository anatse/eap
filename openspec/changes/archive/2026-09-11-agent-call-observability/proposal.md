# Видимость MCP-вызовов агента: не только записи, но и чтения

## Почему

Пользовательская находка (`tasks/errors_11.09.2026`, пункт 3): "Где-то нужно также посмотреть какие
вообще вызовы делал агент за сессию." Сегодня `AgentActivityPage.tsx` показывает реальные действия
агента — но только те, что проходят через `AgentGateway::record_provenance`
(`crates/agentgw/src/lib.rs:1343-1388`), а её вызывают исключительно write-инструменты:
`propose_file_change` (`:7109`), `open_merge_request`/mark-produced (`:7295`, `:6980`, `:8117`,
`:8200`), `submit_review` (`:7739`), `post_comment` (`:7821`), `record_decision` (`:8584`).
Read-only инструменты — `list_spec_changes` (`:5430`), `get_working_agreement` (`:5358`),
`get_agent_run` (`:8081`), `list_agent_runs` (`:8058`), `list_agent_activity` (`:8227`), все
`semantic_search_*`/`get_*` — никогда не вызывают `record_provenance` и нигде не фиксируются:
человек, открывший `AgentActivityPage`, не видит подавляющее большинство того, что агент реально
делал за сессию — только конечные записи.

Проверено напрямую, не предположено: `record_provenance` — простая вставка в `agent_provenance`
(`:1358-1382`), без собственной проверки trace-loop (та проверка — отдельная,
`validate_artifact_trace`, и вызывается только write-инструментами перед записью). Вызвать
`record_provenance` для read-инструмента безопасно и не потребует привязки к принятой задаче —
никакой read-инструмент сегодня и не требует такой привязки, это и должно остаться так.

Отдельно существует ещё один, независимый канал — `crates/metadata/src/mcp_audit.rs` +
`apps/server/src/mcp_audit.rs::KafkaMcpAuditPublisher`, пишущий в топик `mcp-tool-call`
(`apps/server/src/events.rs:73`), зеркалируемый в общую таблицу `audit_event`
(`apps/server/src/audit.rs`) с уже существующим REST `GET /audit-events`
(`apps/server/src/audit.rs:160`). У него нет ни одной вызывающей стороны на read-инструментах и
нет ни одной страницы в `web/` — экран design.md называет и отклоняет как основу для этой фичи
(см. Развилка 1).

## Что меняется

- Каждый read-инструмент MCP, у которого есть естественный `repo_id`, после успешной
  аутентификации и авторизации вызывает `record_provenance` тем же способом, что уже делают
  write-инструменты — с `outcome`, отражающим успех/ошибку вызова, и без метаданных трассировки
  спецификации (`repository_change_id`/`agent_task_id`/`commit_sha`/`merge_request_id` остаются
  `NULL` — эти поля осмысленны только для write-действий).
- `AgentActivityPage.tsx` рендерит эти записи в уже существующем таймлайне run'а и в общем списке
  активности — тот же компонент, тот же REST-эндпоинт (`GET /repos/{id}/agent-activity`), без
  нового экрана. Требуются только заголовки/описания для новых `action`-значений
  (`agent_activity_page.actions.<action>.title/description` в обоих `locales/*.json`), иначе
  список инструментов будет падать в generic-заглушку.
- Явно НЕ входит в этот change (назвать, не замолчать): инструменты без естественного `repo_id`
  (`list_repositories`, любой чисто системный/кросс-репозиторный вызов) — см. design.md, Развилка
  2. Второй, уже существующий канал (`mcp_audit`/`audit_event`) не трогается и не получает
  собственный UI в этом пасе — см. Развилка 1.

## Impact

- `crates/agentgw/src/lib.rs` — новый общий helper (обёртка над `record_provenance` без
  метаданных трассировки), вызов из каждого read-инструмента, у которого есть `repo_id`.
- `web/src/pages/AgentActivityPage.tsx`, `web/src/locales/en.json`, `web/src/locales/ru.json` —
  заголовки/описания для новых `action`-значений.
- Не зависит от других открытых change'ов. Делит capability с этим change'ом — новая,
  `agent-observability`, поскольку ни одна существующая (`agent-execution-policy`,
  `agent-native-sdd`, `agent-working-agreement`, `code-review`,
  `operational-resource-efficiency`, `pilot-execution`) не про видимость вызовов — см. design.md.

## Критерий результата

Открыв `AgentActivityPage` для репозитория после сессии, где агент делал read-only вызовы
(`list_spec_changes`, `get_working_agreement` и т.п.) вперемешку с write-действиями, человек видит
оба класса действий в одном таймлайне, каждое — с содержательным заголовком, а не сырым именем
инструмента или generic-заглушкой.
