# Долговечные проверки с тестовым runtime

## Why

Проверка commit `eea95243b7f7a818f0816d699b2e84cbf7a76359` началась 2026-10-09 в 12:30:52 UTC и записала failure в 12:42:36 UTC. Клиент MCP прекратил ожидание через 300 секунд, хотя Kubernetes Pod на узле `fedora` продолжал компиляцию. Тест затем упал на подключении к Postgres внутри Pod. Это воспроизводимое препятствие для задачи 4.47 change `ai-product-lifecycle-workbench`, а не доказательство отсутствия provider receipt.

- `crates/agentgw/src/lib.rs:9303`: слот удерживается на время синхронного вызова.
- `crates/agentgw/src/lib.rs:3421`: polling ждёт terminal Job без deadline; логи собираются только после terminal.
- `crates/agentgw/src/lib.rs:9393`: aggregate Check Run сохраняется после runner; промежуточный Job не виден через MCP.
- `crates/test-support/src/lib.rs:70`: maintenance Postgres по умолчанию находится на loopback; поддерживается `TEST_PG_MAINTENANCE_URL`.
- `apps/server/src/main.rs:3995`: fixture требует БД и создаёт Kafka producer с loopback-адресом.
- `db/changelogs/0028-commit-embedding.sql:24`: реальные миграции требуют pgvector.
- `demo/mcp_stdio_bridge.py:48`: bridge имеет собственный HTTP timeout 120 секунд. Его использование текущим harness не установлено; источник наблюдённых 300 секунд остаётся отдельной диагностикой.

## What changes

Добавить долговечное validation execution, быстрый асинхронный запуск, MCP/REST чтение статуса и ограниченных логов, UI выполняемых проверок, отмену/deadline и reconciliation после перезапуска. Объявленные задачи получают операторские профили изолированных тестовых сервисов; первый профиль — disposable Postgres с pgvector. Готовность сервисов проверяется до дорогой сборки. Существующий синхронный инструмент и Check Run contexts сохраняются как совместимые оболочки над тем же execution.

## Impact

Новая capability `validation-execution`; дополняет принятые `repository-native-build-tasks` и `spec-driven-acceptance-execution`. Затрагивает metadata/migrations, agentgw/Kubernetes runner, server REST/reconciler, web checks/validation UI, parser `.platform/tasks.yaml`, эксплуатационную документацию и тестовую оснастку.

Опирается на принятый repository-native-build-tasks и действующий Agent Run trace. Результат runtime-части нужен для доказательства 4.47; receipt/breaker-контракты 4.47–4.49 не меняются. Старую operations-задачу `bf971cb3-649e-451a-8375-8bb2dc3d4cd5` использовать как trace подготовки предложения; после слияния proposal выполнять новые adopted tasks.

Общий server/controller перезапускает пользователь после слияния. Новый общий build cache и увеличение квоты не входят в этот change: они не исправляют потерю наблюдаемости и отсутствие тестовой БД.


## Наблюдаемость из проверок (2026-11-29)

Проверка validation Job вела на diff коммита, а лог был доступен только на отдельной странице после завершения: из MR builds нельзя было увидеть, что Job пишет с момента старта. Change добавляет чтение лога прямо в панели проверок (живой, пока Job выполняется), ведёт `target_url` проверки на её исполнение и даёт администратору организации список всех прогонов всех её репозиториев.
