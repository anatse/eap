# Контекст MVP-критического пути

## 2026-09-24 — 6.1: единая change-витрина

Задача 6.1 реализуется как read-only вертикальный срез вокруг точного
`repository_change.id`. Backend endpoint
`GET /repos/{repo_id}/changes/{change_id}/view` проверяет доступ к репозиторию и
собирает только связанные по UUID объекты: задачи и их зависимости, Agent Runs,
checkpoints, provenance-артефакты, MR, checks, Dev verification evidence и
conversation sessions. UI доступен по адресу
`/repos/:repoId/changes/:changeId/view`.

Usage не подменяет отсутствующие данные нулём: `input_tokens`, `output_tokens` и
`reported_cost_micros` становятся `null`, если хотя бы один связанный run не
сообщил соответствующее значение; рядом возвращается признак полноты
агрегации. Блокеры включают незавершённые задачи, незакрытые blocking review
items и checks с неуспешным или отсутствующим conclusion.

Проверки этого среза на 2026-09-24:

- `CC=/usr/bin/gcc CXX=/usr/bin/g++ CARGO_TARGET_DIR=/tmp/egp-codex-target2 cargo check -p server` — успешно; остался только ранее существовавший warning `SecretValue`.
- `npm run build` в `web` — успешно; Vite сообщает только существующее предупреждение о крупных chunks.
- `git diff --check` — успешно.

Полное end-to-end доказательство через авторизованный API и заполненную БД
остаётся обязательным до перевода задачи в `TESTED`/`DONE`; одна компиляция не
считается доказательством read-модели.
