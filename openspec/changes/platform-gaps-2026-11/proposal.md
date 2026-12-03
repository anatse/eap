## Почему

Живой стенд показал три несвязанных, но однотипных разрыва между тем, что
платформа уже умеет, и тем, что обещает своим интерфейсом.

**Образы.** `require_human_catalog_action` и `agent_catalog_write_refusal`
запрещают любому agent-токену создавать, менять и проверять образы, хотя
`agent-runtime-images` REQ-ARI-005 требует «администратора организации», а не
человека. Агент-администратор при этом может менять profile и deployment, то есть
правило несогласовано. На практике после каждого redeploy новый worker image
нельзя прописать в каталог без человека; пара 6.10 ждала этого.

**gitlink.** Запись дерева с mode 160000 (EntryKind::Commit) в diff и просмотре
файла обрабатывается как blob: платформа ищет OID сабмодуля в ODB суперпроекта и
получает «object could not be found», поэтому MR с bump'ом сабмодулей
неревьюируем, хотя mergeability и merge работают. Записать gitlink через AEP
тоже нельзя: `propose_file_change` принимает только regular/executable/symlink.

**Ссылки на задачи.** `task_reference` заполняется только из сообщений коммитов
в момент индексации push. Заголовок и описание MR, комментарии и review не
сканируются; добавление нового паттерна не переиндексирует историю. Пользователь
настраивает шаблон и не видит ни одной ссылки — ни в MR, ни в старых коммитах.

## Что меняется

- В `agent-runtime-images` добавляется требование: агент-администратор
  регистрирует, обновляет и проверяет образ с обязательной проверкой digest в
  registry и audit; human-only для secrets/provider/registry/MCP сохраняется.
- Новая capability `repository-content`: gitlink в diff (MR и per-commit), в
  get_file_content/blame и в записи через propose/commit; без чтения чужого
  объекта и без расширения ACL.
- Новая capability `task-references`: сканирование MR title/description и
  комментариев теми же org-паттернами, хранение области ссылки, backfill истории
  при создании/изменении паттерна, API и UI-ссылки.

## Влияние

Затрагиваются `apps/server` (model_catalog, merge_requests/diff, files,
task_references, indexer), `crates/agentgw` (gitlink-write, скан MR-текста),
`crates/metadata` (миграции: область task_reference, backfill), `crates/git`
(чтение дерева с gitlink), `web` (страница зеркал не затрагивается; MR, файлы,
страница организации). Вне области: зеркала (отдельный change), issues/MR в
трекере, LFS, geo-replication. Слияние MR выполняет человек.
