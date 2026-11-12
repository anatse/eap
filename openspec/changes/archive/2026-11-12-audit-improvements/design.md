# Решения и границы реализации

## Сохраняемые основания

Rust workspace, transport adapters REST/MCP, PostgreSQL transactional outbox, Git ref CAS и структурированная architecture.yaml сохраняются. Аудит не оправдывает глобальное переписывание и не разрешает обход Merge Gate. Сперва воспроизвести каждый дефект на изолированных данных: красный тест → минимальное исправление → зелёный тест → mutation исходного guard возвращает красный. Нельзя проверять копию SQL/architecture/authorization вместо используемого артефакта.

## D1: идентичность deployment resource (решение до AUD-007)

A: repo+environment (нынешний подход) не покрывает общий Dev. B: стабильный ID ресурса в architecture deployment binding с ACL и отдельными owner repo у lease. C: глобальная блокировка всего Dev ограничивает независимые deployments. **Рекомендация B**, с канонической идентичностью provider/target и явным migration mapping существующих scope. Не разрешать клиенту объявлять чужой scope строкой. Отдельно установить queue wait deadline, hold TTL, fencing и политику unknown: TTL не является доказательством остановки Jenkins.

## D2: операторский backup/restore (решение до AUD-010)

A: интеграция существующих инфраструктурных backup jobs + единый manifest/restore runbook. B: отдельный CLI поверх существующих helper/repositories. **Начать с инвентаризации A**, CLI добавлять только для отсутствующих операций. Без стендового restore нельзя выбрать окончательный путь. Inventory: PostgreSQL, Git refs/objects, LFS/blob, необходимые Vault keys, конфигурация и версии. ONNX/Ollama — восстановимые большие артефакты, но путь их сохранения влияет на RTO. Нельзя считать наличие PV доказательством backup. Согласовать целевые RPO/RTO и хранение секретов отдельно; не записывать секреты в Git.

## D3: единый application layer (решение до AUD-011)

A: синхронизировать две реализации вручную. B: маленькие transport-neutral команды с авторизацией, transaction и event schema в общей библиотеке. C: выделить новый сервис. **Рекомендация B**: начать с task transition, сохраняя доменные interfaces; не вводить зависимость agentgw от server и git от metadata/auth. P0 guards не должны ждать полной декомпозиции.

## Выполнение и совместимость

1. AUD-001/002 закрыть независимо, проверив разрешённые worker/controller действия и human merge. Не выдавать обычному PAT неограниченные полномочия как обходной путь.
2. AUD-003 привязать к gate snapshot и durable recovery partial Git/DB commit; Git и SQL нельзя объявлять одной транзакцией.
3. AUD-004 использовать реальную PostgreSQL транзакцию общего repository unit-of-work, не in-memory mutex. Доставка остаётся at-least-once с dedup.
4. AUD-005/006/007 — один согласованный Dev state machine, но отдельные проверяемые slices. Existing sessions без snapshot мигрировать в явное reconciliation-required, не угадывать provider.
5. AUD-008 сначала исправить модель/diagnostics; добавление нового executable adapter — только отдельным обоснованным scope.
6. AUD-009 не закрывает MVP автоматически. Сверять SHA/evidence с durable tasks и accepted requirements через существующий lifecycle.
7. AUD-010…012 — улучшения после риска целостности. Не удалять helper/allow только ради отсутствия warning и не ослаблять CI.

## Приёмка

Для каждого AUD: ссылка на исходный контракт, failing test на реальном пути, исправляющий commit/MR, зелёный запуск с SHA/окружением и red mutation. Для static documentation drift — mutation настоящего файла и parser/consumer. Для runtime/restore — изолированный стенд, без изменений рабочих репозиториев. Завершение одной задачи не объявляет весь audit реализованным.
