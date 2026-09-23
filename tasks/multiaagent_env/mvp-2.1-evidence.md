# MVP 2.1 — evidence и состояние

Дата фиксации: 2026-09-23.

## Что теперь является исполняемым

Managed controller читает versioned `DispatchCatalog`, а не только плоский
список Pod-профилей. Catalog содержит profile, model deployment,
compatibility profile, credential reference, runtime role и concurrency limit.
При reconciliation durable intent дополнительно проверяет существование и
готовность runtime/deployment и валидность `SecretRef`.

Скрипт `scripts/run-agent-controller-k8s.sh` генерирует catalog для
`qwen2.5-coder:1.5b-instruct`, а `k8s/dev-stack/agent-controller.yaml` передаёт
его в controller через ConfigMap. Значение model credential остаётся в
Kubernetes Secret.

## Проверки кода

- `cargo test -p agent-controller --lib` — 15/15 passed.
- `cargo check -p agent-controller -p agent-controller-core` — passed.
- `sh -n scripts/run-agent-controller-k8s.sh` — passed.
- `git diff --check` — passed.

Коммит реализации: `4cbee6f4133` (`Wire managed controller to versioned
dispatch catalog`).

## Что ещё нужно для закрытия 2.1

Нужен живой acceptance-прогон, который отдельно покажет выбор explore/coding
профилей, bounded queue/capacity denial, deny по scope/network/tool и удаление
одноразового repository grant после завершения Job. Текущий live catalog уже
документирован в `tasks/multiaagent_env/dev-stand.md`, но это ещё не заменяет
эти наблюдаемые проверки.
