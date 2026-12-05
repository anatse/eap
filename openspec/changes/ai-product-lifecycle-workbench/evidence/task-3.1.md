# Доказательства task 3.1

Дата: 2026-10-05. Ветка собрана от платформенного `master` `4954f69355ce7c79f47732ff980657150a5fdeda`; модель Agent Run — Luna.

## Красный и зелёный прогон

Focused integration test: `cargo test -p server product_process_start_is_idempotent_and_keeps_the_published_version -- --nocapture`.

- Красный до реализации: тест подключился к настоящей PostgreSQL, импортировал настоящий `openspec/processes/ai-product-lifecycle.yaml` через production importer, затем получил `404 repository not found` на ещё отсутствующей команде pause. Это поведенческий отказ, а не ошибка сборки.
- Дополнительный красный после расширения теста: подтверждение возвращало `200 confirmed=true`, хотя у связанной задачи оставалась активная двухминутная controller reservation. Тест ожидал `202 confirmed=false`; это обнаружило гонку между reservation и принятием паузы.
- Зелёный после исправления: `1 passed; 0 failed`. Тест проверил повторяемость команд, durable `pausing` до завершения связанного run и освобождения reservation, controller confirmation после безопасной границы, запрет reservation на паузе, resume и историю команд, изоляцию связи task→execution, сохранение pinned версии после новой публикации и выбор новой версии только следующим execution.

Оба прогона требуют локальную PostgreSQL и выполнялись в worktree с `TMPDIR`, Cargo cache и target под `.tmp`, `.cache` и `.target`.

## Сопутствующие проверки

- `cargo test -p agent-controller --lib`: 63 passed, 0 failed. Sandbox сначала запретил локальные mock listeners; повтор вне sandbox прошёл.
- `cargo check -p spec --lib`: первоначально красный, потому что production dependency не включала `chrono/serde` для сериализуемой durable history; после включения feature прошёл.
- `npm run build` в `web`: прошёл (`tsc -b`, Vite production build); Vite сообщил о большом существующем bundle.
- `git diff --check`: прошёл.
- `cargo test -p agent-controller` целиком: не прошёл на пяти тестах fixture-пакета worker; focused controller lib suite прошёл. Ошибка не относится к изменённой логике pause reconciliation.
- `cargo fmt --all -- --check`: обнаружил форматировочные расхождения в существующих файлах workspace; форматирование автоматически не применялось.

## Граница доказательства

Тест использует настоящие Git-документ и importer, PostgreSQL, серверные маршруты и строки durable history. Отдельный end-to-end перезапуск изолированного controller во время `pausing` не запускался; восстановление опирается на durable статус execution и периодическую reconciliation контроллера.
