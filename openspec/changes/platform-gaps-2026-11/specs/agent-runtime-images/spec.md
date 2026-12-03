## ADDED Requirements

### Requirement: Агент-администратор управляет образами агентов
<!-- id: REQ-ARI-010 -->
Платформа MUST позволять агенту, действующему с правами `Admin` организации, регистрировать образ, обновлять его reference и запускать проверку образа в registry — теми же API и под теми же проверками, что и для человека. Проверка manifest по digest в registry MUST оставаться обязательной; `accept_unverified` для образа агенту MUST быть запрещён. Запись MUST сохранять `actor_kind=Agent` и provenance (`agent_run_id`, `repository_change_id`). Human-only MUST сохраняться для provider, registry, secrets, MCP connections и удаления образа.

#### Scenario: Агент-админ обновляет образ после redeploy
- **WHEN** агент с Admin организации отправляет новый reference с digest, который registry отдаёт
- **THEN** образ сохранён новой версией с `verified_at`/`verified_digest`, запись имеет `actor_kind=Agent` и provenance
- **AND** следующий Job использует этот digest без участия человека

#### Scenario: Агент без Admin
- **WHEN** агент без роли Admin организации пытается зарегистрировать или изменить образ
- **THEN** платформа отказывает, как и раньше

#### Scenario: Digest отсутствует в registry
- **WHEN** агент указывает reference, которого registry не отдаёт
- **THEN** образ не сохраняется, причина видна вызывающему

#### Scenario: Агент принимает непроверенный риск
- **WHEN** агент пытается сохранить образ с `accept_unverified`
- **THEN** платформа отказывает: непроверенный риск принимает только человек

#### Scenario: Соседние human-only виды не открылись
- **WHEN** agent-токен пытается изменить provider, registry, secret, MCP connection или удалить образ
- **THEN** отказ остаётся прежним
