# Tasks

Опирается на принятый architectural package docs/ee/ (MR 5a3c6e3a, dc0b0f3c; Design Acceptance PASS)
и measured baseline MR 02f263d1. Слияние proposal и adoption предшествуют выполнению задач.
Дефекты c06907bb (zero executed tests) и 21dcc54c (MCP/server Merge Gate inconsistency) закрываются
в рамках этого change. Срезы соответствуют принятым slices a–e.

## 1. Structured verification results (slice a)
- [ ] 1.1 репозиторий: enterprise-git-platform; Исследовать форматы структурированных результатов актуального Rust toolchain (libtest JSON и альтернативы) и определить схему versioned verification result manifest без замены test runner (REQ-UVE-001, REQ-UVE-002; доказательство: red/green тесты парсера исполняют реальные прогоны cargo test, включая 0 тестов и ignored; ловушка: доверять выводу candidate-контролируемого кода).
- [ ] 1.2 репозиторий: enterprise-git-platform; Реализовать доверенный сбор манифеста в validation runner (platform-controlled step) с provenance и целостностной привязкой к execution record (REQ-UVE-001, REQ-UVE-002; зависит от 1.1; доказательство: манифест создаётся вне доверия к stdout, fake-вывод кандидата не даёт evidence; ловушка: принять JSON без проверки producer boundary).
- [ ] 1.3 репозиторий: enterprise-git-platform; Закрыть zero-test success: регрессии на 0 тестов, отсутствующий/отфильтрованный/ignored/skipped/failed тест, incomplete manifest, cancelled/timed_out (REQ-UVE-009, REQ-UVE-010; зависит от 1.2; доказательство: реальные прогоны с дефектом c06907bb сначала red; ловушка: считать passed-счётчик доказательством).

## 2. Идентичности и единый планировщик (slice b)
- [ ] 2.1 репозиторий: enterprise-git-platform; Ввести build identity (канонический хеш + развёрнутая запись) и verification workload identity с durable intent и состояниями planned/queued/running/succeeded/failed/cancelled/timed_out/lost/unknown (REQ-UVE-003, REQ-UVE-004, REQ-UVE-007; зависит от 1.2; доказательство: сценарии с общим binding дают один intent; рестарт контроллера не создаёт дубликат; ловушка: включить scenario в физический ключ).
- [ ] 2.2 репозиторий: enterprise-git-platform; Реализовать unified verification planner: reuse результатов suite, группировка недостающих совместимых проверок с учётом частичного пересечения, отказ от дополнительного Job при running coverage (REQ-UVE-005, REQ-UVE-006; зависит от 2.1; доказательство: воспроизводимый кейс SDEL даёт ноль повторных совместимых прогонов и одну сборку; ловушка: считать expected coverage evidence).
- [ ] 2.3 репозиторий: enterprise-git-platform; Согласовать acceptance scheduler и standard validation scheduler через общий план и durable intents, включая одновременные запросы и повтор после потери ответа (REQ-UVE-004, REQ-UVE-007; зависит от 2.2; доказательство: concurrent запросы дают одно исполнение; ловушка: in-memory lock вместо durable intent).

## 3. Projection и Merge Gate (slices c–d)
- [ ] 3.1 репозиторий: enterprise-git-platform; Реализовать детерминированную acceptance projection с canonical identity, normative fingerprint, binding, exact SHA, фактической конфигурацией, ссылками на individual results и политикой неудач/повторов/конфликтов (REQ-UVE-008, REQ-UVE-010; зависит от 2.2; доказательство: failed сохраняется, произвольный passed attempt без policy не создаёт evidence; ловушка: переписывание historical evidence).
- [ ] 3.2 репозиторий: enterprise-git-platform; Развить authoritative server Merge Gate до единого объяснения obligations (satisfied/pending/running coverage/missing/failed/stale/incompatible) и устранить рассогласование MCP/server — дефект 21dcc54c (REQ-UVE-011; зависит от 3.1; доказательство: сравнение состояний MCP и server на реальном MR; ловушка: отдельный независимый evaluator).
- [ ] 3.3 репозиторий: enterprise-git-platform; Отобразить в существующем MR interface executions, фактические результаты, покрытие obligations, reused evidence, missing checks и предотвращённые дубликаты (REQ-UVE-012; зависит от 3.1; доказательство: UI-тест на воспроизводимом MR; ловушка: отдельный dashboard).

## 4. Before/after acceptance (slice e)
- [ ] 4.1 репозиторий: enterprise-git-platform; Подготовить воспроизводимый acceptance-кейс, эквивалентный MR 02f263d1, измерить physical executions, unique identities, фактические прогоны, дубликаты, фазы компиляции, дополнительные pods, длительность и, при доступности, CPU-seconds/memory-time (REQ-UVE-006, REQ-UVE-009, REQ-UVE-011; зависит от 3.2; доказательство: измеренный before/after на реальном прогоне, без synthetic evidence; ловушка: объявить оценку 53.8% гарантированным эффектом).
