## Срез 1 — Credentials и транспорт
- [ ] 1.1 Реализовать org-scoped repo credentials с opaque ID и CRUD API для HTTPS token, username/password и SSH private key (Sonnet; без зависимости; REQ-RMR-001; доказательство: тесты API на настоящей БД подтверждают область организации и отсутствие секрета в ответах; ловушка: повторно использовать SecretRef каталога моделей вместо repo secret).
- [ ] 1.2 Подключить credentials к реальным git fetch/push через askpass и SSH keyfile 0600 + known_hosts; санитизировать URL, argv, tracing и ошибки (Sonnet; зависит от 1.1; REQ-RMR-002; доказательство: настоящий git против приватного HTTPS/SSH remote и проверка argv/логов; ловушка: тестирует собранную команду, но не дочерний git процесс).

## Срез 2 — Безопасный pull и импорт
- [ ] 2.1 Добавить pull-семантику both через изолированный namespace, fast-forward-only публикацию heads и отчёт конфликтов; сохранить импортируемый pull (Sonnet; зависит от 1.2; REQ-RMR-003, REQ-RMR-007; доказательство: реальные локальные bare remotes и локальные коммиты, которые остаются после divergence; ловушка: проверяет только fetch namespace, а не настоящие refs репозитория).

## Срез 3 — Push, both и echo guard
- [ ] 3.1 Реализовать push/both без force по умолчанию, события с mirror/attempt provenance и подавление обратного push (Sonnet; зависит от 2.1; REQ-RMR-003, REQ-RMR-004; доказательство: реальный git push, отказ non-fast-forward и тест цикла через фактический consumer; ловушка: тестирует флаг guard отдельно от маршрута события).

## Срез 4 — История и API
- [ ] 4.1 Добавить таблицу попыток, retention и `GET /repos/{id}/mirrors/{mirror_id}/syncs` с обновлёнными/отклонёнными refs и санитизированной диагностикой (Sonnet; зависит от 1.2 и 3.1; REQ-RMR-005; доказательство: интеграционный тест на настоящей БД проходит через реальный scheduler/consumer и HTTP API; ловушка: mock repository не доказывает миграцию и scoped API).

## Срез 5 — UI и приёмка
- [ ] 5.1 Добавить выбор направления и credentials, SSH credential type, направление в списке и раскрываемую историю/логи на странице зеркал (Sonnet; зависит от 4.1; REQ-RMR-006; доказательство: UI-тест создаёт приватное зеркало с credential и открывает его историю; ловушка: проверяет только payload API без взаимодействия страницы).
- [ ] 5.2 Пройти сценарии приватного HTTPS pull/push, SSH deploy key, both без потери коммитов, loop guard, отказа без credentials и маскирования; сохранить команды, реальные git-логи, UI screenshots и before/after evidence (Sonnet; зависит от 5.1; REQ-RMR-001…007; доказательство: acceptance на точном SHA MR и evidence по каждому сценарию; ловушка: документирует успешные тесты без зафиксированного red-before-green).