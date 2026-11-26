## Почему

В `apps/server/src/mirrors.rs` API принимает `credentials_secret_id` и направление, но публичного API создания repo credentials нет; `web/src/pages/RepoMirrorsPage.tsx` отправляет только URL. `apps/server/src/mirror_scheduler.rs` разрешает секрет с anonymous fallback и обновляет ветки через force refspec. `crates/git/src/git_binary.rs` встраивает HTTP credentials в URL команды git; SSH ключ как управляемый секрет не поддержан. Метаданные `crates/metadata/src/mirror.rs` хранят только последний статус, без истории попыток. UI показывает только последний бейдж. Эти факты описаны также в существующей задаче `c0004678-93b5-45f0-8bf0-063c069f00b5`.

## Что меняется

Новая capability `repository-mirrors` задаёт контракт для org-scoped HTTPS/SSH credentials, pull/push/both, безопасного Git транспорта, защиты от потери refs и echo-loop, журналирования попыток, API и UI. Решения и границы зафиксированы в `design.md`.

## Влияние

Затрагиваются `crates/metadata`, `crates/git`, `apps/server` (включая scheduler, push indexer, imports), миграции БД, React API и `RepoMirrorsPage.tsx`. Вне области: geo-replication region-B, LFS, issues/MR. Слияние MR выполняет человек.