# Доказательства восстановления `main.rs`

## Focused red

После merge MR `7382a265-1337-4029-ae96-29645aa79876` сборка `cargo run --bin server` падала в `apps/server/src/main.rs:7863`: SQL-строка в тесте была оборвана маркером пропуска вывода. Следующие ошибки Rust про неизвестные prefix и незакрытый delimiter были каскадными.

## Исправление и green

Полный файл восстановлен из merge parent `c63daed3c09f1eff6aaa0d4963cccaec9306b265`; добавления task 3.2 перенесены отдельно: routes cancellation и focused assertions. Сборка тестового target и focused integration test прошли:

```text
cargo test -p server product_process_start_is_idempotent_and_keeps_the_published_version -- --nocapture
1 passed
```

`git diff --check` прошёл. Изменение migration `0179` в этом исправлении не включено.
