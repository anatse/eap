# Контекст

Платформа уже хранит MR-комментарии с diff anchors и follow-up задачи и запускает managed agent runs с профилями/skills. Нужен durable pipeline нескольких специализированных reviewer-агентов и синтезатора, который не публикует устаревший результат.

# Решения

## D1. Единственный триггер v1

Использовать case-insensitive фразу `AI Review` в title. Не добавлять labels и comment commands: пользователь выбрал title tag для MVP (message:6, message:8). Одно repo-level правило выключено по умолчанию. При открытии/reopen с маркером, его добавлении к открытому MR или новом head SHA при сохранённом маркере ставить работу в очередь.

## D2. Durable generation и идемпотентность

Хранить generation для `(repo_id, mr_id)` в PostgreSQL; увеличивать только при переходе маркера absent→present. Идентичность работы: `(repo_id, mr_id, head_sha, generation)`. Дедуплицировать event delivery, уникальными ограничениями БД предотвращать дубли при retry, рестарте и конкуренции. В PostgreSQL также хранить состояние запусков, task fingerprints и IDs сводок.

При новом SHA, удалении маркера или закрытии MR отменять работу best effort. Publish gate повторно получает title, SHA и статус MR; результат публикуется только если MR открыт, маркер сохранён, SHA совпадает, запуск не отменён.

## D3. Managed pipeline и бюджет

Переиспользовать managed execution/skills. Для каждого reviewer задаются модель, skills и focus; правило задаёт последовательный/параллельный режим и модель синтезатора. Максимум — 5 reviewer-агентов и 10 минут wall-clock. Все агенты read-only, diff передаётся как недоверенные данные.

Общий конечный token budget проверяется до первого model call. При превышении или невозможности подтвердить лимит запуск завершается без частичной публикации.

## D4. Findings и публикация

Синтезатор объединяет дубли и сохраняет provenance. Agreement count — эвристика, confidence — только телеметрия. Line anchor допустим только для строки текущего diff; finding об отсутствии теста/проверки может использовать file-level anchor и дедуплицируется по `(file, category, normalized title)`.

По умолчанию публиковать одну сводку без inline-комментариев, только major/critical. Follow-up tasks выключены; при отдельном разрешении создаются только для critical. Fingerprint `(repo, MR, file, category, normalized title)` не включает SHA/generation, повторная проблема ссылается на существующую задачу.

Долговечно хранить сводки по MR/SHA/generation. При новом результате старую discussion SHOULD разрешить и добавить reply; если разрешение недоступно, использовать идемпотентный reply по старому comment ID и новому generation.

## D5. Вне v1

Нет labels, comment commands, нескольких правил, inline-комментариев, auto-approve и auto-merge. Права на комментарии и задачи разделены.

## D6. Managed-роль `reviewer` и канал результата

Reviewer — четвёртая роль профиля рядом с `coding`/`explore`/`propose`. Explore-роль переиспользовать нельзя: её результат — ответ в conversation (`publish_explore_result`), и ревью потребовало бы синтетического диалога. Coding-профиль даёт write-инструменты и нарушает read-only.

Роль `reviewer` read-only: тот же read-only цикл, что explore (поиск/чтение/спецификация), без checkout, edits, commits, команд и merge request. Результат reviewer'а worker публикует MCP-инструментом `publish_reviewer_result` в durable таблицу `ai_review_reviewer_result` (`repo_id`, `mr_id`, `head_sha`, `generation`, `kind` = `reviewer`/`synthesis`, `position`, `body`). Привязка идёт по Agent Run → задаче reviewer'а, без conversation-сессии.

Сервер ставит managed runs: по одному на reviewer (модель/skills/focus из правила) и один на синтезатор; diff передаётся в задаче как недоверенные данные. Generation и дедупликация остаются из D2. Валидация findings, anchors и дедупликация — 1.4; публикация сводки и publish gate — 2.1; дренаж `ai_review_run` — 1.4/2.1.

Цена решения: новая роль затрагивает каталог профилей, controller dispatch, worker mode, набор grant-инструментов и одну миграцию. Поэтому она вынесена в задачи 1a.1/1a.2, и 1.3 использует роль, а не прямой model call.

## D7. Исполнитель v1 — model gateway

Дренаж 2.3 исполняет reviewer'а через `GatewayAiReviewExecutor` (OpenAI-совместимый `/chat/completions` model gateway с service token), а не через controller Job. Причина: managed-role путь (D6) уже готов по роли и каналу результата, но запуск managed run'а из правила — отдельный, ещё не построенный адаптер. Он заменяет исполнителя за тем же `AiReviewExecutor`, не меняя pipeline, лимиты и бюджет. В v1 skills попадают в промпт как подсказки, инструментов у reviewer'а нет — read-only по построению. Когда появится managed adapter, он становится исполнителем по умолчанию, а gateway-путь остаётся запасным.

## D8. Reviewer — профиль каталога, а не модель

Ревью исполняется managed runs, как coding, а не через gateway (D7 остаётся запасным путём). Reviewer в правиле — catalog profile роли `reviewer` (image, модель, skills, лимиты) плюс focus, а не свободная строка модели. Синтезатор — отдельный profile. На одно ревью правило задаёт набор профилей reviewer'ов со специализацией, порядок — последовательный или параллельный (процесс), затем синтезатор отдельным профилем.

Почему так: controller выбирает профиль по роли и пину `product-process-profile:<id>@<version>`; модель, skills и лимиты приходят из профиля, а worker получает их уже собранными. Свободная модель в правиле не даёт managed run'у ни профиля, ни журнала.

Адаптер ревью: на `queued` run ставит по задаче на reviewer'а (тег `reviewer` + пин профиля) и `ai_review_reviewer_job`; controller исполняет их, worker публикует `publish_reviewer_result`; когда все результаты на месте, адаптер ставит задачу синтезатора тем же механизмом; публикация сводки — 2.1. Общий 10-минутный лимит и token budget остаются на уровне review-run.

Цена: меняются схема правила и UI (выбор профилей вместо строки модели), drain становится асинхронным (задачи → результаты → синтез). Это задачи 3.1–3.3; gateway-исполнитель остаётся работать, пока профильный путь не включён правилом.

### Предустановленные профили

Платформа поставляет шесть профилей роли `reviewer` (создаются для организации при первом включении правила; image берётся из существующего worker-профиля организации, deployment привязывает оператор через runtime):

- `dba` — **DBA**: схемы, миграции, индексы, блокировки, планы запросов, совместимость данных.
- `developer` — **Developer**: корректность, границы, обработка ошибок, тесты, читаемость.
- `architect` — **Software Architect**: границы модулей, контракты, зависимости, масштабирование, соответствие архитектуре.
- `support-devops` — **Support Engineer / DevOps**: деплой, конфигурация, наблюдаемость, откат, эксплуатационные риски.
- `security` — **CyberSecurity Engineer**: доступ, секреты, инъекции, недоверенный ввод, утечки данных.
- `review-supervisor` — **Review supervisor** (синтезатор): сводит результаты reviewer'ов, снимает дубли, сохраняет provenance; сам код не ревьюит.
