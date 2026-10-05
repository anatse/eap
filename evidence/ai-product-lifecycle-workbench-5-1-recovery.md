# Evidence восстановления задачи 5.1

Дата: 2026-10-05. Репозиторий: `b55623ed-10b1-414b-8985-3f8da06df039`.
Платформенный master повторно получен через настроенный платформенный Git remote: `dc4bc24573aa3e62d0c002d0193df8ee7f73a74d`. GitVerse origin в основном checkout не использовался. Рабочая копия изолирована в `.worktrees/ai-product-lifecycle-5-1-recovery`.

Задача: `4c96a95f-c10b-4ef2-9d13-e5f3ed5e1275`; Run: `509bb60e-855f-46fc-a2dc-ca4917684e17` (Codex, модель `gpt-6`, открыт после нового claim).

## Найденные отказы и исправления

- Реальный REST/MCP тест показал, что задача и commit/check чужого execution в том же change загрязняли проекцию текущего execution. SQL-наблюдатели теперь фильтруют по `product_process_execution_id`; привязка уже существующей задачи синхронно создаёт посещения этапа.
- Human acceptance возвращал `201`, но stage оставался `unknown`. После action и записи в acceptance archive теперь синхронно обновляется durable-посещение.
- Миграция `0181-product-process-review-history.sql` существовала на диске, но отсутствовала в `changelog-master.xml`. Она зарегистрирована перед `0182`; новый SQL сохраняет историю, регистрирует согласованные источники, учитывает ownership и имеет rollback.
- Во время rework execution должен оставаться paused, пока человек записывает новую Discovery-версию. Старая версия и повторное согласование прежней пары SHA оставляют resume закрытым; новая положительная Discovery-пара проходит только после approval, записанного для этой версии. Используется существующий resolver миграции 0181 с проверкой новой версии.

## Выполненные проверки

В папке рядом лежат исходные логи red/green, миграции и manifest с SHA-256 каждого лога и изменённого Rust/SQL файла.

- Red: ownership на реальном маршруте; human acceptance с реальным action; отсутствующая регистрация 0181; rework, обнулённый последующей записью; запись Discovery во время pause; approval старой пары SHA.
- Green: `cargo test --offline -p server product_process_ -- --nocapture --test-threads=1` — 6 passed.
- Green: реальные acceptance и Discovery REST-тесты — по 1 passed.
- `cargo clippy --offline --workspace --all-targets -- -D warnings` — завершился без предупреждений.
- Все 186 миграций применены в порядке из `changelog-master.xml` к новой изолированной PostgreSQL базе. Функции MR review и rollback resolver зарегистрированы. Тест rollback/reapply выполняет SQL-инструкции из самой 0182 в транзакции; история посещений совпадает до, после rollback и после повторного применения.
- `git diff --check` прошёл.

Snapshot `runtime-before.json` содержит фактическую REST/MCP-проекцию до изменений. Единственный execution репозитория уже был terminal `cancelled`, revision 5; его исторический SHA определения и content SHA записаны в snapshot. Это диагностический след, не доказательство итоговой сквозной приёмки. Новые значения Dev из фикстур не выдаются за фактическое развёртывание.

## Оставшаяся часть 5.1

Текущий diff закрывает найденные кодовые дефекты, но сам по себе не предъявляет новый живой Discovery/Delivery прогон, реальный Dev version или наблюдение обновлённого браузерного viewer. Поэтому задача остаётся `in_progress`, её checkbox остаётся открытым. Для завершения нужен новый живой прогон после принятия кода человеком и обновления runtime, с фактическими check SHA, Dev version, решениями и browser evidence.

