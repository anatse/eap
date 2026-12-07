# Full Pin — hotfix лимита длины skill tag

Основание: Owner Decision «B / Full Pin Validation Hotfix». Scope не
расширялся: исправлен только обнаруженный дефект.

## Дефект

Валидный Full Pin адресует deployment его настоящим UUID:

```
product-process-deployment:35d1dfe1-facc-47f8-9bf3-1e8db708fbbd@2
```

Длина: 27 (префикс) + 36 (UUID) + 2 (`@2`) = 65 символов. Форменный
валидатор отклонял тег лимитом `MAX_SKILL_TAG_LEN = 64`, поэтому
утверждённую конфигурацию нельзя было закрепить, а controller fail-closed
блокировал dispatch (`pinned deployment … is not in the confirmed catalog`).

## Проверенные контракты

| Путь | Где | Ограничение длины |
|---|---|---|
| REST create/update | `apps/server/src/agent_tasks.rs`, `validate_skill_tags` | было 64, стало 80 |
| MCP create | `crates/agentgw/src/gateway/lookup.rs`, независимая копия | было 64, стало 80 |
| seed / adoption | внутренний repository-путь, не agent HTTP/MCP | своего лимита нет |
| PostgreSQL | `agent_task.skill_tags TEXT[]` (0105) | ограничения длины нет |
| controller | `execution_pin` / `pin_catalog_violation` | лимита длины нет; сравнивает `deployment.id` с UUID |
| frontend | `web/src` | дублирующей валидации нет |

Slug как альтернативная идентичность deployment не добавлялся. Проверка
полномочий на пин не ослаблялась: агент по-прежнему не может создать или
изменить execution pin.

## Red → Green

| Тест | Red | Green |
|---|---|---|
| `server::agent_task_lifecycle::a_full_pin_with_a_uuid_deployment_is_accepted_and_stored_unchanged` | 400 `skill tag "…@2" exceeds 64 characters` | 201/200, теги сохранены без изменений |
| `agentgw::gateway::lookup::skill_tag_length_tests::a_uuid_deployment_pin_fits_and_the_cap_still_refuses_an_over_long_tag` | `exceeds 64 characters` | ok |
| `server::agent_tasks_tests::an_agent_cannot_create_a_task_with_an_execution_pin_over_mcp` (расширен Full Pin) | — | ok: человек создаёт Full Pin с UUID, агент по-прежнему получает отказ |
| `agent-controller::product_process_profile_tests::a_uuid_deployment_pin_resolves_exactly_its_deployment_and_refuses_an_unknown_one` | — | ok: закреплённый deployment разрешается, неизвестный блокируется |
| `server::agent_task_lifecycle::an_agent_cannot_change_an_execution_pin_but_can_change_ordinary_tags` | — | ok: полномочия не ослаблены |

Максимальная длина сохранена: тег из 81 символа по-прежнему получает 400.
Многозначная версия deployment (`@17`) принимается.
