# Задача 4.2 — контракт стадии и Git import

Дата: 2026-10-06. База платформенного master:
`778911e1bea708c4a0b4d8338b10f69f42e82e78`.
Task: `28d9666b-f81e-4495-92e1-937591b8ef0a`.
Agent Run: `7147abd7-5102-4493-86ca-48eeb6821e76` (открыт с model_id `luna`).
Основание: REQ-PLW-009…011, явно подтверждённые пользователем D8–D12.

## Проверенное поведение

- Настоящий checked-in YAML служит входом парсера; schema v2 принимает
  закреплённые профиль/backend и before/after skillsets. RBAC role хранится
  отдельно. Неизвестный backend отклоняется. v1 остаётся observation и
  отклоняет новые bindings; v2 требует явного controller_driven.
- Git importer получает реальные commits в локальном bare Git и работает
  с настоящей отдельной Postgres БД, мигрированной файлами репозитория.
  Профиль и skillsets разрешаются в каталоге организации репозитория через
  точные исторические версии, даже когда каталог уже имеет новую версию.
  Неизвестный профиль, skillset и profile_version 99 сохраняют последнюю
  валидную проекцию и оставляют объясняющую ошибку импорта.
- Перед публикацией v2 создан pinned v1 execution. После настоящего Git
  импорта v2 у него прежний definition SHA и observation; числа agent_run,
  managed_job_intent и task-status-changed outbox событий не выросли.
- Настоящие REST/MCP маршруты возвращают новые поля и режимы execution;
  старый v1 snapshot сохраняет observation после публикации v2. Существующие
  тесты ownership, revision, pause/resume/cancel и review gate проходят.
- Viewer выводит режим, профиль с версией/backend и упорядоченные before/after
  skillset references; TypeScript и production bundle успешно собираются.

## Red → green

Первый focused red: парсер настоящего YAML отклонил execution_mode как
неизвестное поле до расширения контракта. После реализации — 6/6 тестов
`cargo test -p spec --lib product_process::tests:: -- --nocapture`.

Дополнительная мутация настоящего importer: отключён вызов
validate_process_catalog_bindings. Тест
git_import_resolves_versioned_agent_bindings_in_the_repository_catalog
упал на `an invalid profile must preserve the last good projection`:
недопустимый commit заменил valid SHA. Вызов восстановлен; финальный тест
проходит, включая unpublished version и отсутствие dispatch pinned v1.
Ошибка slug тестовой организации была исправлена до этой поведенческой
мутации и доказательством red не считается.

## Проверки

- Парсер product_process: 6/6.
- Финальный server test binary собран: `cargo test -p server --bin server --no-run`.
- Фильтр product_process_ на настоящей отдельной БД: 6/6, включая REST/MCP.
- Focused Git importer test после восстановления и дополнения proof v1: 1/1.
- `cargo check -p server --tests`: успешно.
- `cargo clippy -p spec -p server --tests --no-deps -- -D warnings`: успешно;
  новый Default приведён к derive с явным observation как default variant.
- `npm run build --prefix web`: успешно, включая tsc и Vite.
- `git diff --check`: успешно.

Временные файлы, npm/cargo/ccache, target и библиотека для линковки тестов
находятся внутри собственного worktree. Для server tests скопирована уже
доступная ONNX Runtime 1.22; inference эти тесты не выполняют. Shared runtime
не перезапускался. Глобальный cargo fmt --check не зелёный: baseline имеет
массовые расхождения на нетронутых файлах; форматирование workspace не применялось.
Браузерный прогон UI и выполнение controller-driven стадий здесь не доказаны.

## Граница среза

Реализован контракт и импорт задачи 4.2. AgentExecutionAdapter, invocation,
scheduler и реальный Discovery/Delivery прогон остаются задачами 4.3–4.9/5.1.
5.1 не завершена. Уведомление о model-limit-continuation учтено: полный diff
от актуального master сохраняет retry/cancel/resume-wait; изменения безопасной
границы ожидающего лимит повтора в корректирующем срезе не переопределяются.
Следующие задачи этим Run не начинаются.
