# Расследование роста памяти server — 31.08.2026

## Вывод

Причина подтверждённого роста памяти была в startup backfill, а не в обычном
HTTP-обслуживании. В системе было два независимых усилителя:

1. code-search backfill строил `diff_tree(EMPTY_TREE_OID, tip)` и создавал
   line hunks для всего дерева; повторный запуск также добавлял документы в
   уже заполненный persistent Tantivy index.
2. semantic-file backfill использовал тот же тяжёлый diff-путь, а `fastembed`
   по умолчанию запускал ONNX Runtime на всех CPU хоста и обрабатывал входы
   динамическими батчами. На машине с 72 CPU это приводило к ступенчатому
   росту allocator/memory-pattern footprint.

## Что изменено

- добавлен guard: code-search backfill пропускается, если persistent
  file-content index уже содержит документы;
- cold semantic-file backfill теперь обходит `list_tree` итеративно и читает
  только blob content, без создания полного `TreeDiff` и hunks;
- добавлены настройки `APP_TOKIO_WORKER_THREADS`,
  `APP_INDEX_BACKFILL_CONCURRENCY`, `APP_EMBEDDING_INTRA_THREADS` и
  `APP_EMBEDDING_BATCH_SIZE`;
- в ONNX wrapper передаётся явный thread cap и batch cap;
- demo запускает ограниченный профиль (`16 / 1 / 4 / 1`) и jemalloc с
  bounded decay.

## Реальный прогон

Корпус: текущий demo data, включая крупный dogfood-репозиторий; запускался
release-бинарь с Minikube-инфраструктурой и TLS на `127.0.0.1:8080`.

| Профиль | Результат |
|---|---|
| До semantic fix, `APP_EMBEDDING_INTRA_THREADS=4`, без batch cap | RSS вырос примерно с 1.0 до 13.1 GB за 90 секунд; `VmData` достиг ~20.7 GB; процесс был остановлен до OOM |
| После semantic tree fix, но без ONNX batch cap | RSS снова вырос до ~13.1 GB; tree traversal сам по себе не устранил проблему |
| После всех изменений, `INTRA_THREADS=4`, `BATCH_SIZE=1` | RSS 0.92–1.09 GB в течение 110 секунд; `VmData` 3.0–3.37 GB; `VmSwap=0`; рост не продолжился |

Проверки доступности после исправления: `GET /healthz` вернул `200` (`ok`).

## Ограничения доказательства

Это подтверждает исправление наблюдаемого demo-сценария и устраняет
подтверждённый runaway growth при старте. Это не заменяет длительный soak-тест
на production-корпусе: перед увеличением `APP_EMBEDDING_BATCH_SIZE` или числа
параллельных backfill необходимо отдельно снять RSS/heap/cgroup limits.

Существующий on-disk Tantivy index не удалялся: его очистка была бы потерей
данных. Guard предотвращает дальнейшее накопление дублей; отдельная задача
maintenance/rebuild нужна для контролируемого уменьшения уже разросшегося
индекса.
