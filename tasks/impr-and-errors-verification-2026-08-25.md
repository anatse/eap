# Проверка статуса `tasks/impr_and_errors.md` — 2026-08-25

Проверка велась **не по тексту самого файла**, а по коду и живой базе: наличие колонок в
`information_schema.columns`, применённые changeset'ы в `databasechangelog`, существование
реальных модулей и компонентов. Ниже — что подтвердилось, что нет, и две поправки к самому
файлу.

## Сводка

| № | Пункт | Заявлено | Проверено | Чем подтверждается |
|---|---|---|---|---|
| 1 | Иерархия «Проект» | СДЕЛАНО | **подтверждено** | `organization.is_project` и `organization.architecture_doc` есть в живой БД; changeset `0044-organization-project-fields` применён; `web/src/components/ProjectPanel.tsx` существует |
| 2 | Панель статистики (GitVerse) | — | **не сделано** | страницы нет в `web/src/pages/` |
| 3 | Полный текст коммита + метаданные ИИ | СДЕЛАНО | **подтверждено** | `apps/server/src/rationale.rs`, `web/src/components/RationalePanel.tsx`, поле `commit` в `CommitDiffResponse` (`history.rs`) |
| 4 | Обратный поиск по задачам | СДЕЛАНО | **подтверждено** | `list_references_by_text` в трёх слоях (metadata / server / agentgw); индекс `task_reference_repo_text_idx` живой; changeset `0046` применён |
| 5 | Дашборд использования (insights) | — | **не сделано** | страницы нет |
| 6 | Модерация с наследованием org→repo | — | **частично** | см. поправку 1 ниже |
| 7 | Branch protection rules | СДЕЛАНО | **подтверждено** | `branch_protection.allowed_pushers` в живой БД; changeset `0045` применён |
| 8 | Релизы, теги, артефакты | — | **не сделано** | таблиц `release`/`artifact` не существует |
| 9 | Планирование задач для агентов | — | **не сделано** | есть только `task_reference` (парсинг ссылок из коммитов), планирования нет |
| 10 | Многоязычность (русский) | — | **не сделано** | ни i18n-библиотеки, ни словарей в `web/src` |

Все четыре пункта `[СДЕЛАНО]` — реальные. Ни один не оказался «написано, но не работает».

## Поправка 1 — пункт 6 честнее пометить «частично», а не «нет»

Словарь правил модерации уже существует и работает на уровне репозитория:

- `branch_protection.required_approvals` — минимум одобрений;
- `branch_protection.required_human_approvals` — минимум одобрений от людей (NF-41);
- обязательные check-run'ы (`mr_status_check`), агрегируемые в `merge_gate::aggregate_check_state`;
- всё это применяется в `merge_requests::merge_merge_request` перед любой git-операцией.

Не хватает ровно **одной оси** — уровня организации и наследования вниз по дереву с
возможностью переопределения на репозитории. Причём семантика «ближайший узел побеждает»
в проекте уже реализована и оттестирована в `org_role_binding` (casbin + `org_scope_match`),
то есть переиспользуется, а не изобретается.

Вывод: это заметно дешевле, чем читается из формулировки пункта, и потому должно стоять
в приоритетах выше, чем сейчас.

## Поправка 2 — устаревший комментарий в коде

В `crates/metadata/src/branch_protection.rs` поле `required_human_approvals`
задокументировано как:

> **Inert**: нечего это поле пока не читает — `mr_review::required_approvals_satisfied`
> считает все одобрения независимо от `author_kind`, а Merge Gate обращается только
> к `required_approvals`.

**Это больше не так.** NF-41 довёл работу до конца:

- `apps/server/src/merge_requests.rs:480` читает `matched_rule.required_human_approvals`;
- `apps/server/src/merge_gate.rs` принимает его как отдельное измерение решения
  (см. тест на строке ~278: агент одобрил, но `required_human_approvals=1` — merge заблокирован).

Комментарий отстал от кода. Мелочь, но именно такие комментарии потом читают как
источник правды — стоит поправить.

## Чего нет в списке, но названо в конкурентном разделе того же файла

Вводная часть `impr_and_errors.md` описывает Cursor Origin и явно называет два отличия,
которые в список «Наброски» не попали:

1. **Stacked pull requests** — «позволяет ИИ-агентам продолжать работу над следующими
   изменениями, не дожидаясь завершения проверки предыдущего запроса». В коде отсутствует:
   у `merge_request` нет ссылки на родительский MR. При этом `source_repo_id` /
   `target_repo_id` уже независимы, то есть половина модели готова.

2. **Автоматическая починка упавшего CI** — «другой ИИ-агент может попытаться самостоятельно
   исправить проблему в фоновом режиме». Составные части лежат по местам и работают:
   check-run с `conclusion=failure`, автопостер разбора провала (`failure_summary.rs`),
   изолированная песочница `validate_proposed_change`. Отсутствует только петля, которая
   на провал будит агента.

Обе вещи бьют по заявленной цели («приблизиться к конкурентам по удобности для программистов
и ИИ») сильнее, чем большинство пунктов текущего списка.

## Метод проверки (для воспроизведения)

```sh
# колонки, заявленные пунктами 1 и 7
psql -c "SELECT table_name||'.'||column_name FROM information_schema.columns
         WHERE (table_name='organization' AND column_name IN ('is_project','architecture_doc'))
            OR (table_name='branch_protection' AND column_name='allowed_pushers');"

# применённые миграции
psql -c "SELECT id FROM databasechangelog WHERE id ~ '^004[4-6]';"

# индекс пункта 4
psql -c "SELECT indexname FROM pg_indexes WHERE indexname='task_reference_repo_text_idx';"

# отсутствие пунктов 8/10
psql -c "SELECT table_name FROM information_schema.tables WHERE table_name ~ 'release|artifact';"
grep -rln "i18n\|useTranslation\|react-intl" web/src/
```
