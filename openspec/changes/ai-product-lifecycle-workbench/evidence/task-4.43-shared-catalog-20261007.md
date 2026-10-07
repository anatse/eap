# 4.43: общий каталог и ограничение выбора профиля

База: платформенный master `4f86a109ca2e14fb914c76d7b29e384de2f8d8f1`.
Задача: `5de777a3-5695-46bb-ac41-220cee9b7320`.
Agent Run: `da246061-255c-4c7b-852e-8319cf5747bd` (Luna).
Изолированный worktree: `.worktrees/plw-shared-catalog-luna-20261007`.

Чистая проекция `build_catalog` и `resolve_skill_set` перенесена из серверного
модуля в `metadata::agent_catalog`, доступный серверу и MCP. Серверный feed
и существующее разрешение скилов используют эту же реализацию через re-export.
Текст перенесённого алгоритма сверён с базой; изменена только видимость
`resolve_skill_set`. Добавлена необходимая зависимость metadata от существующего
agent-controller-core, без нового crate или каталога.

`DispatchCatalog::for_profile` ограничивает текущий каталог одним именем и
точной версией либо его максимальной текущей версией. Выбор готовности,
assignment, роли исполнения, deployment и capacity продолжает выполнять
существующий `dispatch`. Неготовая текущая версия не заменяется исторической.
Controller использует общий метод для прежних explicit task pins.
Git schema, рабочий YAML, Start, retry/cancel/resume-wait не изменены.

## Проверки

- До переноса настоящий REST feed с отдельной тестовой PostgreSQL БД прошёл
  `agent_catalog_is_a_dispatch_catalog_the_controller_can_parse_and_dispatch_from`.
- Focused red нового метода: реализация без ограничения вернула три профиля
  вместо одного; `named_profile_resolution_keeps_exact_pins_and_never_falls_back`
  упал с `left: 3, right: 1`. После реализации green; все 63 теста core прошли.
- Mutation red перенесённой проекции: сдвиг версии runtime на единицу сломал
  реальный REST feed с `NoEligibleProfile ... @0:missing_profile`. Проверка
  привязки runtime/assignment также упала с `left: 1, right: 2`. Мутация снята.
- Финальный `cargo test -p server --bin server agent_catalog -- --nocapture`:
  16/16, включая настоящий REST feed. Обновление профиля через REST даёт
  profile/runtime версии 2 без правки runtime; точный pin 1 не выбирается
  из текущего feed; disabled deployment блокирует общий выбор. Scope и ETag
  сохраняют прежнюю семантику.
- `cargo test -p agent-controller --lib
  controller_dispatch_catalog_is_restricted_to_the_pinned_explore_profile
  -- --nocapture`: 1/1 с обычными features.
- `git diff --check` успешен.

Старый unit fixture создавал каждый связанный объект в отдельной случайной
организации и не доходил до проверки версии. Fixture исправлен на единый scope;
отдельный тест разных организаций сохраняется. Проверка controller без default
features исполнила 0 тестов и не использована как доказательство; корректная
проверка выполнена с обычными features. Все temp/cache/target внутри worktree.

Это доказательство только 4.43. MCP получает доступ к общему слою через свою
существующую зависимость metadata; подключение обоих Start к resolved binding
остаётся 4.45. Не доказаны браузерный Start→Run, typed Discovery result или 5.1.
Shared server/controller не перезапускались. Следующий срез не начинался.
