## 1. События и durable оркестрация

- [ ] 1.1 Добавить repo-level правило и PostgreSQL generation/run state (Sonnet; REQ-CR-014; доказательство: миграция и тест на реальной БД, красный до миграции; ловушка: дедупликация только в памяти).
- [ ] 1.2 Подключить MR title/head/status события к durable dispatch по `AI Review` (Sonnet; зависит от 1.1; REQ-CR-014; доказательство: open/reopen, добавление/снятие маркера, новый SHA и повторная доставка; ловушка: любое редактирование title запускает прогон).
- [ ] 1.3 Реализовать managed reviewer/synthesizer pipeline с read-only режимом и общим pre-flight token budget (Opus; зависит от 1.1, 1.6; REQ-CR-014; доказательство: интеграционный прогон sequential/parallel, лимитов 5/10 минут и отказа до model call; ловушка: budget проверяется постфактум или на агента отдельно).
- [ ] 1.4 Валидировать finding schema, anchors, deduplication и provenance (Sonnet; зависит от 1.3; REQ-CR-015; доказательство: красные тесты для точного diff и file-level findings; ловушка: неподтверждённая строка публикуется).
- [ ] 1.5 Добавить роль профиля `reviewer`: read-only worker mode, dispatch по тегу и каталог профилей (Opus; REQ-CR-014; доказательство: профиль reviewer диспатчится в read-only режим и не получает write-инструментов; ловушка: reviewer наследует coding-набор инструментов).
- [ ] 1.6 Добавить `publish_reviewer_result` и durable `ai_review_reviewer_result` (Opus; зависит от 1.5; REQ-CR-014; доказательство: прогон reviewer'а публикует результат по своему Agent Run без conversation-сессии; ловушка: результат привязывается к диалогу или к глобальной таблице без generation).

## 2. Публикация и приёмка

- [ ] 2.1 Реализовать summary comment, publish gate и durable stale lifecycle (Opus; зависит от 1.2, 1.4; REQ-CR-014, REQ-CR-015; доказательство: интеграционный прогон повторно читает title/SHA/status и не создаёт дубль; ловушка: gate использует старый снимок MR).
- [ ] 2.2 Реализовать опциональные follow-up tasks с fingerprint и UI-настройки (Sonnet; зависит от 1.1, 1.4, 2.1; REQ-CR-015; доказательство: default off, critical threshold, reuse task и раздельные права; ловушка: fingerprint содержит SHA/generation).
- [ ] 2.3 Провести end-to-end приёмку на реальных MR events и PostgreSQL: retry/restart, новый SHA при активном запуске, снятие маркера, превышение budget, stale summary и повторный finding (Opus; зависит от 2.1, 2.2; REQ-CR-014, REQ-CR-015; доказательство: red-before-green и фактические model calls/comments/tasks; ловушка: тест подменяет pipeline его копией).

## 3. Managed-ревью через профили

- [ ] 3.1 Заменить модель reviewer'а на профиль каталога и хранить процесс ревью стадиями (профили стадии + parallel/sequential, профиль supervisor, свод после каждой стадии); поставить предустановленные профили DBA, Developer, Software Architect, Support/DevOps, CyberSecurity и Review supervisor (Opus; REQ-CR-014; доказательство: миграция и REST-тест сохраняют стадии и профили, UI собирает процесс из предустановленных профилей, повторное включение не дублирует их; ловушка: в правиле остаётся свободная строка модели или стадии теряют порядок).
- [ ] 3.2 Перевести drain на managed-процесс: стадии по порядку, параллельные reviewer-задачи с пином профиля, supervisor после каждой стадии, публикация итога (Opus; зависит от 3.1; REQ-CR-014; доказательство: интеграционный прогон `(DBA || Architect) -> Supervisor -> (Support || CyberSec) -> Supervisor` собирает результаты и публикует сводку; ловушка: drain продолжает звать gateway напрямую или склеивает стадии в один параллельный залп).
- [ ] 3.3 Live-приёмка managed-ревью: журнал reviewer- и synthesizer-run'ов, последовательный и параллельный порядок, отмена по маркеру/head (Opus; зависит от 3.2; REQ-CR-014, REQ-CR-015; доказательство: run'ы с журналом и опубликованная сводка на реальном MR; ловушка: проверка ограничивается gateway-путём).
