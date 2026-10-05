# Task 4.1: команды execution

База проверки — подтверждённый платформой `master` `d259b6fca9614f2b9cc8f7706238817b654f2388`. Проверен реальный REST route с PAT и PostgreSQL; тест использует опубликованный контракт процесса, таблицы execution/command/outbox и router приложения.

## Red

В `apps/server/src/spec_api.rs` временно удалена проверка `Action::Write` в `command_product_process_execution`. Тест `product_process_commands_enforce_ownership_revision_and_resume_idempotency` упал на запросе от пользователя с валидным PAT и без ACL репозитория: маршрут вернул HTTP 202 и сохранил `pausing`, ожидался HTTP 403. Проверка доступа восстановлена.

## Green

Тот же тест прошёл после восстановления guard. Он проверяет:

- PAT пользователя без ACL получает 403;
- execution из другого repo/change через чужой путь получает 404;
- команда со stale `expected_revision` получает 409 и не создаёт строку команды;
- повтор pause сохраняет одну запись истории;
- resume создаёт одну durable dispatch запись для явно привязанной задачи;
- повтор resume после пересоздания router возвращает прежнюю revision и не добавляет dispatch или command.

Команда:

```sh
CARGO_HOME="$PWD/.cargo-home" CARGO_TARGET_DIR="$PWD/target" TMPDIR="$PWD/.tmp" CCACHE_DIR="$PWD/.cache/ccache" CCACHE_TEMPDIR="$PWD/.tmp/ccache" cargo test -p server product_process_commands_enforce_ownership_revision_and_resume_idempotency -- --nocapture
```

Результат: `1 passed; 0 failed` на реальной PostgreSQL. Для focused red временная мутация дала `left: 202, right: 403`. Тестовый запуск также вывел 8 `dead_code` предупреждений в существующих функциях server; изменённый тест их не вводит.

Первый запуск внутри sandbox остановился до теста из-за запрета подключения к `127.0.0.1:5432`. Тот же запуск вне sandbox прошёл против уже работающей БД; shared runtime не перезапускался. `TMPDIR`, cargo home/cache, `ccache`, target и этот evidence находятся в worktree.
