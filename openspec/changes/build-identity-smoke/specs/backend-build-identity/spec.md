# Backend build identity

## Purpose

Позволить команде проверить точный исходный commit запущенного backend и связать его с Dev verification.

## ADDED Requirements

### Requirement: Диагностика backend сообщает точный исходный commit
<!-- id: REQ-BID-001 -->
Backend MUST публиковать в build-info SHA commit, из которого собран исполняемый образ. Dev verification MUST сохранять запрошенный SHA и фактически наблюдённый SHA отдельно; результат MUST быть успешным только при точном совпадении. Отсутствующее значение MUST оставаться неизвестным и MUST NOT считаться совпадением.

#### Scenario: Совпавший build identity
- **WHEN** Dev verification проверяет backend, собранный из запрошенного commit
- **THEN** evidence содержит одинаковые запрошенный и фактически наблюдённый SHA
- **AND** проверка отмечена успешной

#### Scenario: SHA отсутствует или расходится
- **WHEN** backend не сообщает SHA либо сообщает другой commit
- **THEN** evidence явно показывает отсутствие или несовпадение
- **AND** Dev verification не отмечается успешной
