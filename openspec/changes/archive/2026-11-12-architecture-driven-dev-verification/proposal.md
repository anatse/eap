> **Архив с неполной сборкой, 2026-11-12** (proof-driven-delivery, задачи 2.1 и 2.2). Дельта слита в `openspec/specs/architecture-driven-dev-verification/spec.md` без непостроенных требований; их текст и причина — в `unbuilt-requirements.md`.

# Проверка агентской реализации на Dev по архитектурной модели

## Why

Пользователь выбрал Dev как первый долговечный стенд: временная среда агента
исчезает, а деплой выполняется внешним инструментом, например Jenkins:
`tasks/multiaagent_env/context-decisions.md:15`.

Модель уже знает Environment/EnvironmentSource и DeploymentUnit
(`crates/architecture/src/parser.rs:224`, `deployment_store.rs:67`), а Jenkins
и Check Run API реализуют исходящий webhook и обратный результат. Но источник
конфигурации ещё не задаёт разрешённую deployment action, координацию общего Dev
или восстановление неизвестного результата после смерти агента.

## What changes

Новая capability `architecture-driven-dev-verification`: привязка Dev к
разрешённым внешним deployment adapters/jobs, точные версии кода и конфигураций,
lease общего стенда, status reconciliation, проверки/логи и evidence в MR.
REQ-ADV-001…008 выделены MCP 2026-09-14. V1-B, V2-A, V3-B и V4-B ратифицированы пользователем 2026-09-14.

Статус: **принята и реализована**. Реальная проверка выполнена через Jenkins
на общем Dev; evidence и ограничения reference adapter зафиксированы в
`tasks/architecture-driven-dev-verification-task-3.1-evidence.md`.

## Impact

- Расширяет architecture projection, не создавая отдельный каталог стендов.
- Использует Check Run API и webhook delivery; Jenkins остаётся владельцем
  внутреннего job state, платформа хранит связь, статус и доказательства.
- Зависит от agent-work-continuity для внешних операций и от profiles/access
  для инструментов/секретов. Managed pool необязателен: внешний worker тоже
  может выполнить контракт.
- Не включает test/IFT/load/prod; только Dev. Не строит Jenkins внутри платформы.
- Затрагивает architecture, metadata, agentgw, server, UI и integration adapters.
