## 1. Preview

- [x] 1.1 `SpecStore::consolidation_preview`: сравнение собственной и системной проекций, `new_capabilities`, `new_requirements` с `id_issued`, `identical_requirements`, коллизии; без записей.
- [x] 1.2 REST `GET /repos/{id}/spec/consolidation-preview` с теми же правилами System-резолюции (один участник, не SPEC; несколько System — 409).
- [x] 1.3 MCP `preview_spec_consolidation` поверх того же store-метода.

## 2. Генерация

- [x] 2.1 MCP `start_spec_consolidation` (human-only): блокировка при коллизиях, добавление только отсутствующих capability/требований, выделение недостающих id, детерминированный slug и отказ на повторный вызов.
- [x] 2.2 Draft MR в SPEC-репозитории с proposal/design/spec-дельтами; без слияния и без удаления локальной копии.

## 3. Доказательство

- [x] 3.1 Unit-тесты SpecStore: новая capability, совпавшее требование, разошедшийся текст, невыделенный id, отсутствие собственной спеки.
- [x] 3.2 Серверный тест REST+MCP на одной проекции; регресс SPEC-роли (400).
- [x] 3.3 Серверный тест генерации: draft MR, новые id, идемпотентный повтор, коллизия блокирует, агентский токен отклонён.
- [x] 3.4 `cargo test -p spec --lib consolidation`, `cargo test -p server spec_consolidation`, golden MCP перегенерирован.
