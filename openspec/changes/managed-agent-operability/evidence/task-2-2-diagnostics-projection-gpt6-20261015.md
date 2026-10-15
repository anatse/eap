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
