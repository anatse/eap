# Дизайн: Evidence Graph (Ф2, первый срез)

## Контекст и границы

Ф2 `architecture-v2` отвечает на вопрос «чем подтверждён переход». Первый срез не меняет сами переходы: он создаёт место, где доказательство хранится как неизменяемый факт, подключает к нему два существующих источника и сообщение агента и даёт читать это через API. Правила переходов (`TransitionRule.requires`) и снятие D3 у `product_process` — следующий change: им нужен готовый индекс, а не его проект.

Не входит: `TransitionRule.requires`, снятие D3, `xtask lifecycle-test`, рекурсивный обход графа, инструмент MCP, подпись, backfill, производители для `dev_verification_session`, `agent_provenance` и ревью, object storage.

## Что показала проверка кода

Проверка `master` `01df7f70e`.

- `mr_status_check`: одна строка на `(repo_id, sha, context)`, статус `queued|in_progress|completed`, вердикт `conclusion` обновляется на месте. Писатели: `crates/metadata/src/check_run.rs:196` и `crates/spec/src/store.rs:3909`.
- `validation_execution`: терминальный `UPDATE` в `crates/metadata/src/validation_execution.rs:384` внутри транзакции; статусы `succeeded|failed|cancelled|timed_out` и другие терминальные, `implementation_sha` и `manifest_sha256` хранятся в строке.
- Привязка коммита к change'у: `agent_provenance` несёт `commit_sha`, `repository_change_id` и `agent_task_id` (используется в `apps/server/src/tests/checks_review_tests.rs`). Для проверки, поставленной человеком или внешней системой, связи с change'ем может не быть.
- `serde_json` собран с `preserve_order` (`crates/spec/Cargo.toml`), а признаки Cargo объединяются по всему workspace: порядок ключей в `Value` — порядок вставки, а не алфавитный. Digest, взятый от обычной сериализации, зависит от порядка, в котором ключи положил производитель.
- `ObservabilityAdapter`: типы `ObservabilityEvidence`, `ObservabilityEvent`, `ObservabilityQuery`, `ObservabilitySnapshot` и `redact_sensitive` используются только в `crates/adapter-contracts` (реэкспорт в `lib.rs:19`), в `apps/` и других crate'ах их нет.

## Решения

### EVG-D1…EVG-D6. Приняты пользователем 2026-10-26

- **EVG-D1. Объём первого среза.** Индекс `evidence`, два производителя (проверки коммита и validation-исполнения), производитель `agent.reported`, API чтения, красный тест «сообщение агента не продвигает стадию» (в форме: `agent.reported` не удовлетворяет ни одному утверждению), удаление `ObservabilityAdapter`. `TransitionRule.requires`, снятие D3 и `xtask lifecycle-test` — следующий change.
- **EVG-D2. Тело Evidence.** Хранится в строке Postgres (`jsonb`) вместе с digest. Object storage в первый срез не входит; перенос возможен позже по digest, потому что digest не зависит от места хранения.
- **EVG-D3. Backfill.** Нет. Evidence пишется с момента включения; прежние проверки и исполнения остаются в своих таблицах.
- **EVG-D4. `ObservabilityAdapter`.** Удалить трейт, его типы и исключение в `lint-spi`. Вернуть через SPI, когда появится потребитель в Ф6.
- **EVG-D5. Подпись.** В таблице есть nullable-поле `signature`, подпись не реализуется и не проверяется.
- **EVG-D6. in-toto.** Совместимость только по форме полей (`subject`, `predicate_type`, `predicate`). Проверка на реальном consumer'е в первый срез не входит; гипотеза из `architecture-v2` остаётся непроверенной.

### EVG-D7. Имена утверждений

- **Вариант A — общие имена по источнику:** `check.completed{context, conclusion}`, `validation.completed{status, manifest_sha256}`, `agent.reported{outcome}`.
- **Вариант B — имена из `architecture-v2` (`build.passed`, `tests.passed`).** Нужна таблица соответствия «контекст проверки → утверждение»; `context` сегодня произвольная строка (`ci/build`, `ci/test`, `ci/test-x`).
- **Рекомендация: A.** Соответствие контекста утверждению понадобится там, где утверждение потребляется (`TransitionRule.requires`), и придумывать его раньше потребителя значит придумывать вслепую. Вариант B откладывается в следующий change без потери данных: `context` и `conclusion` лежат в теле.
- **Принято 2026-10-26 (EVG-D7): вариант A.** Пользователь принял рекомендацию.

### EVG-D8. Субъект и привязка к change'у

- **Вариант A:** субъект проверки и исполнения — `(repo_id, sha)`, субъект `agent.reported` — run; `repository_change_id` — nullable, берётся из `agent_provenance` по `commit_sha`, если связь есть; `agent_task_id` — nullable.
- **Вариант B:** писать Evidence только когда change известен.
- **Рекомендация: A.** Внешняя проверка без связи с change'ем остаётся доказательством для коммита; запрос «что есть у change'а» её просто не находит. Вариант B теряет такие проверки молча.
- **Принято 2026-10-26 (EVG-D8): вариант A.** Пользователь принял рекомендацию.

### EVG-D9. Канонический digest

- **Вариант A:** `sha256` от канонического JSON (ключи отсортированы рекурсивно, без пробелов) над `{subject, predicate_type, predicate, produced_by}`. `id`, `produced_at` и `signature` в digest не входят.
- **Вариант B:** `sha256` от байтов, как их положил производитель.
- **Рекомендация: A.** Из-за `preserve_order` вариант B даёт разные digest для одного и того же утверждения. Канонизация пишется явным обходом `Value` с сортировкой, а не опорой на поведение `serde_json`.
- **Принято 2026-10-26 (EVG-D9): вариант A.** Пользователь принял рекомендацию.

### EVG-D10. Поверхность чтения

- **Вариант A:** только REST (`GET /repos/{id}/evidence` с фильтрами по `sha`, `repository_change_id`, `predicate_type`).
- **Вариант B:** REST и инструмент MCP `list_evidence`.
- **Рекомендация: A.** Инструмент MCP меняет golden-поверхность агентов и требует решения о том, что агент вправе читать о чужих проверках; первому срезу хватает REST и проверки на нём.
- **Принято 2026-10-26 (EVG-D10): вариант A.** Пользователь принял рекомендацию.

## Модель данных

```text
evidence {
  id uuid, digest text (sha256 hex, EVG-D9),
  repo_id uuid,
  subject_kind text ('commit' | 'agent_run'), subject_ref text,   -- sha или id run'а
  predicate_type text, predicate jsonb,
  produced_by_kind text ('execution' | 'human' | 'external_system'), produced_by_id text,
  repository_change_id uuid null, agent_task_id uuid null,
  produced_at timestamptz default now()  -- время сервера
  signature bytea null                    -- EVG-D5, не используется
}
```

- Строка неизменяема: триггер отвергает `UPDATE` и `DELETE` (удаление репозитория каскадом остаётся законным и в триггере разрешено через проверку каскада — вариант реализации выбирает задача 1.2 и называет его вслух, если он неочевиден).
- Повторная проверка того же коммита и контекста даёт новую строку; «текущим» считается строка с наибольшим `produced_at`. Прежний вердикт не теряется.
- Индексы: `(repo_id, subject_ref, produced_at DESC)` и `(repository_change_id, produced_at DESC)`.

## Производители

- **Проверка коммита.** Запись при переходе проверки в `completed` — в обоих писателях (`check_run.rs`, `spec/store.rs`). Состояния `queued` и `in_progress` Evidence не пишут. Запись и обновление `mr_status_check` идут в одной транзакции.
- **Validation-исполнение.** Запись в транзакции терминального `UPDATE` (`validation_execution.rs:384`). Отмена до старта (исполнение не дошло до runner'а) — отдельный терминальный путь; задача 2.2 проверяет, какие пути ведут в терминальное состояние, и покрывает каждый.
- **Сообщение агента.** Запись при переходе run'а в терминальное состояние. Утверждение `agent.reported{outcome}`, `produced_by_kind = 'execution'`. Коммита оно не несёт: субъект — run, поэтому запрос по `sha` его не возвращает, а запрос по `repository_change_id` возвращает (тест 1.1 запрашивает именно так).

## Что утверждение может подтвердить

Функция `satisfies(evidence)` возвращает, какие вопросы это Evidence закрывает: `check.completed` с `conclusion = 'success'` закрывает «проверка `context` прошла»; `validation.completed` со статусом `succeeded` — «исполнение прошло на `implementation_sha`»; `agent.reported` — ничего. Ответ API несёт результат функции рядом с каждым Evidence. Это единственное место, где записано различие между доказательством и сообщением агента.

## Риски

- Второй писатель проверок (`spec/store.rs:3909`) пропущен: проверки из него не дают Evidence, и тест на `post_check_run` остаётся зелёным. Закрывается тестом на каждого писателя отдельно.
- Evidence пишется отдельным запросом после обновления проверки: между ними падение оставляет проверку без Evidence. Закрывается одной транзакцией.
- Рост таблицы: каждое завершение проверки — строка. Первый срез не вводит очистку; решение о сроке хранения отложено и записано как не решённое.
