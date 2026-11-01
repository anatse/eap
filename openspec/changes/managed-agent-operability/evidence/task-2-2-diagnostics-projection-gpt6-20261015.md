# 2.2 — согласованная диагностика task и Agent Run

Task `5662beb9-c56b-4ee1-b36d-7d078be0d387`, Run `635ccb75-572f-42b3-8cb7-ca5ae68c1b7a`, модель GPT-6.

REST и MCP теперь используют один безопасный projection диагностических событий. История task показывает событие до создания Run; карточка отдельного Run показывает только привязанные к нему события. Ручной Run получает состояние `manual`. Поля operation key, catalog snapshot и неизвестные данные не отдаются клиенту.

## Проверки

- Red: новый integration test сначала получил `null` вместо projection в REST task history.
- Green: `cargo test -p server managed_start_diagnostics_project_identically_to_task_and_run_reads -- --nocapture` — 1 passed. Тест вызывает реальные REST и MCP read endpoints, проверяет равенство projection, событие без Run, детали managed Run, отдельный manual Run и отсутствие секретных значений.
- `npm run build` — TypeScript и production build прошли.
- Playwright `task_history.spec.ts` — 1 passed на изолированном Vite `127.0.0.1:5174`; браузер проверил причину, этап, неизвестное время прогресса и следующее действие.
- Локали EN/RU разбираются как JSON; `git diff --check` прошёл.

## Пределы

Полный `agent/validate` и validation Job на опубликованном SHA ещё не запускались. Эти локальные проверки не заменяют обязательную изолированную проверку change graph.

## Дополнение: безопасная проекция ожидания dispatch, 2026-11-01

На актуальном `origin/master` отсутствовала безопасная проекция `managed_dispatch_evaluation`, оставшаяся в закрытом MR `6045504f-4615-4a46-b097-694acdfef13c`. Перенесён его срез без переноса закрытого MR: REST и MCP history используют общую проекцию; REST endpoint dispatch-evaluation также отдаёт только безопасную причину и агрегированные категории исключений; UI показывает эти категории. Имена профилей, версии, capability и credential reference не попадают в ответы.

Для настоящей функции `project_dispatch_evaluation` тест `dispatch_projection_aggregates_categories_without_candidate_or_credential_details` был сломан в отдельной мутации: отображение `invalid_credential_ref` заменено на `other`; тест завершился красным на отсутствии `credential_configuration`. Файл восстановлен из резервной копии; `cmp` подтвердил байтовое совпадение. После восстановления тот же тест прошёл: 1 passed.

Проверки на свежем `origin/master` `daa7e3a6a1`:

- `cargo clippy --locked -p agentgw -p server --all-targets -- -D warnings` — успешно.
- `npm ci` по существующему lockfile и `npm run build` — успешно; новых зависимостей в manifest/lockfile не добавлено.
- `git diff --check` — успешно.

DB-backed REST/MCP integration test, Playwright и изолированная platform validation в этом проходе не запускались: тестовая оснастка создаёт отдельную БД, а browser run требует поднять Vite; действующие инструкции разрешают только scratch-схему и запрещают запуск сервера/runtime. Поэтому эти проверки и поведение на живом endpoint здесь непроверены. Ранее записанные результаты первоначального среза 2.2 выше относятся к его отдельному тестовому прогону.
