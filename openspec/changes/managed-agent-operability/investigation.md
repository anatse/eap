# Анализ семи проблем

## Основа и границы

Дата: 2026-10-14. MCP enterprise_git_platform; repository b55623ed-10b1-414b-8985-3f8da06df039, system 0411f04d-b91e-424a-96b5-e390ba24dcee. Снимок Git master: 69f91e1a5cec549aa2ac9a387b9094ee075aa827. Backend Dev: 165a73db1a376639e76addeecbdadb0a626a73b6, schema_head 0204. Локальные изменения и runtime не менялись.

Чтение кода подтверждает конкретные условия/разрывы, но не заменяет свежий behavioral red/green. Истории Run ниже — наблюдавшиеся факты прежних запусков; их нельзя автоматически приписать новому build. User-visible проблемы требуют отдельных воспроизводимых проверок на обновлённом изолированном экземпляре.

## 1. Created и необъяснимые ожидания

В dispatch_managed_plan no_eligible_profile возвращается до prepare_managed_run. Поэтому объяснение «created из-за отсутствующего профиля» — гипотеза, не универсальная причина. Waiting explanation сохраняется в task history, однако отсутствующий каталог, неверный process binding и ошибка reserve только логируются. После prepare_managed_run возможны отказ записи intent.run_id, отсутствие repository_change trace, сбой Secret/checkout/Job submission. Retry/recovery — отдельный путь; 429 не равен отсутствующему профилю.

История public-dialogs 2.1 содержит waiting(no_eligible_profile, role_mismatch) 2026-10-09T12:42:35Z, затем ручной claim и Claude Run; этот Run сейчас running с 2026-10-09T13:01:49Z без summary. Это показывает необходимость различать ручной и managed Run, выводить last progress и объяснять ожидаемые действия. Статус сам по себе не доказывает живой Job. Принятый stale-created-runs исключает старые created из некоторых blocking-checks, но не закрывает их и не объясняет ожидание.

Предлагаем: durable dispatch/start diagnostic рядом с существующими intent/run/task records, reason codes плюс bounded explanation; неизвестная причина обозначается явно. Liveness берётся из lease/Job/worker milestones, не из journal_enabled и не только возраста Run. UI показывает «ждёт профиль», «ждёт лимит до …», «Job не создан: …», «операция неизвестна: сверка», «ручной Run: старта worker не заявлено». Несовместимая конфигурация — исправить, временный limit — ждать, unreachable — повторить lookup; не объявлять все случаи failed.

## 2. Публичность

Предыдущий public-dialogs построил private default, сериализацию и owner PATCH, но задачи доступа/списка/UI ещё не завершены. 2.1 claimed и in_progress; 2.2, 2.3, 3.1, 3.2 blocked. Галочки в текущем RepoConversationPage нет. Дополнительно открытая operations-задача 476112d7-3cdb-4a6b-9e3a-e580bc0401be сообщает утечку сводок приватных бесед в change view; проверка приватности должна включать альтернативные точки входа, не только /conversations.

Решение пользователя в этой сессии: public внутри организации при наличии repo Read; реплики — repo Write, управление видимостью и подтверждение постановки — owner. Переключатель, label и сводки чужих public реализовать в существующем change после авторизационных проверок. Другую claim без команды восстановления не освобождать.

## 3. Adoption и управление

Adoption создаёт agent_task из spec_change_task и связывает repository_change/DAG. Это не то же, что create_task. Есть durable approval/merged MR fence, но MCP проверяет tip mutable branch; после удаления source branch это ломается (уже есть operations a70e79bc-5e16-4904-8f5e-3126304a6cfa). REST/MCP не должны иметь разные способы установления approved source.

Release доступен claimant и лишь очищает claim/status. Даже успешный release не подтверждает прекращение Pod, callback или retry; немедленный новый claim создаёт риск параллельной записи. Cancel/reopen уже существуют, но интерфейс не объясняет условия и не гарантирует согласованного действия на всю цепь.

Предлагаем: preview adoption (SHA/hash, scope, новые/существующие task, blockers, доказанная human approval), один shared backend сервис, idempotent apply pinned plan. Для managed task — отдельная человеческая recovery-команда с task revision и attempt generation; freeze → revoke → observe/cancel → подтверждение остановки → requeue. Живой чужой executor не убивается простым release; unknown блокирует повторный side effect. Ручные Run диагностируются отдельно, без выдуманных Kubernetes acknowledgements.

## 4. Изменение существующей постановки

submit_proposal уже умеет CAS branch и тот же открытый MR, но находит связь в history текущей сессии; закрытый/merged MR отклоняется. Context recovery ищет publication только по task lineage. RepoConversationPage смотрит лишь proposal_created; worker switch признаёт terminal лишь created. Поэтому updated может быть опубликован, но не остановить loop и закончиться no_proposal; это кодовый разрыв, требующий focused test.

Предлагаем два явных режима: revision открытого proposal MR и amendment merged change. Вход содержит target change, expected Git SHA/content hash, исходную сессию, instruction и новую request identity. Потерянный ответ ищет результат по тому же request key; новый user revision не является retry старой публикации. Amendment пишет отдельный MR и plan diff: начатые tasks сохраняют pins, не пересоздаются и не получают новый scope автоматически. Approval новой пары intent/spec требуется снова.

## 5. Ревью: причины и восстановление

Подтверждено чтением артефактов:

- Worker model allowlist содержит только get_working_agreement, transition_agent_run, request_clarification; post_comment/list_replies/list_review_task_history/transition_review_task не предложены. Tool call вне списка отвергается отдельно. Просто добавить prompt «ответь на замечание» недостаточно.
- Risk policy LOW/MEDIUM не содержит post_comment/transition_review_task; grant и gateway tool_allowlist — независимые границы. Их нужно проверять на фактическом scoped grant; чтение списка ещё не доказывает verdict живого вызова.
- validate_review_task_transition запрещает resolve/dismiss/reopen при actor_subject == comment.author_subject. Это identity автора замечания, а не исполнителя исправления. Человек, создавший issue, попадает под запрет; агенты того же human subject тоже могут стать неразличимыми. Принятое R2-B допускает человеку принятие и независимому reviewer-agent чужое исправление.
- UI для open даёт только addressed; dismiss есть лишь для addressed, хотя metadata допускает open → dismissed. После отказа пользователь не имеет полного набора доступных действий.
- Историческая follow-up task 0a1ab3c2-5d6a-48ac-9771-19257b462171 реально была dispatched в role propose, затем failed model_endpoint_failed и cancelled. Журнал Run 30af0c36-3bf2-476d-bf26-1a1e8df81dd3 показывает connection timeout на второй model request, не 429. Эта история требует routing regression test, а не утверждения, что ошибка всё ещё идентична на новом master. Прежний MR уже merged; его gate не используется как текущий blocker.

Исправление: bind follow-up к MR/current head и списку issue; worker получает разрешённые reply/addressed tools только для этой работы. Автор исправления и факт addressed записываются сервером с Run/attempt identity и evidence SHA. Человек с правом принятия может resolve/dismiss с причиной; независимый агент не доказывает независимость лишь новым grant. Неопределённая legacy attribution требует человека, а не blanket allow. Root+parent scope проверяется сервером, reply не создаёт follow-up. Отказ до side effect повторим; потерянный ответ после side effect сверяется по request key. Один активный агрегат на MR, новый attempt сохраняет историю. Open/Addressed blocking удерживает merge независимо от done/cancelled task.

## 6. Контекст и измеренный расход

Coding использует default 400000 символов, удаляет только старые tool results, сохраняет восемь newest messages; задача, system, assistant text/calls и tools schema в общую жёсткую границу не уложены. Context Pack renderer ограничивает 24000 символов, conversation history имеет другой бюджет, Propose/Explore — отдельные loops. Это частичная защита окна, не общая оптимизация стоимости.

Реальный Propose Run 7f0eec90-fe43-4478-8524-4b654c437291: 20 requests, сумма reported prompt_tokens = 303502; request JSON от 6410 до 107227 байт, messages от 2608 до 93647 символов; no_proposal. Это точная сумма полей provider usage, не оценка токенизатором. Счётчик total_tokens некоторых ответов не равен арифметической сумме provider fields; не пересчитываем его как факт.

Три scoped get_working_agreement возвращают общий context каждый раз (4872, 5089, 4992 символа structured result). MCP envelope дублирует structured result в TextContent, но model_request содержит лишь одну выбранную structured-форму: двойной envelope не является доказанным дублем prompt. Повтор общей части соглашения — наблюдаемый дубль.

Предлагаем: сначала метрики input по task/system/history/tools/results/checkpoint и dedup exact content по hash/SHA; затем bounded compaction общего prompt. Канонические действующие инструкции сохраняются целиком один раз. Сводки прошлых наблюдений не становятся policy или acceptance evidence. Raw журнал и checkpoint evidence доступны отдельно. Summary checkpoint содержит версии/источники, решения, работу/проверки, pending side effects и unresolved errors. Не обрезать незавершённую tool-call/result пару; перед POST всегда проверять общий input плюс output reserve. Измерять savings на реальных одинаковых transcripts; отдельно качество продолжения и retry/restart invariants. Не обещать процент экономии до прогона.

## 7. Внешние MCP

Предложение: platform proxy, а не произвольное сетевое подключение внутри worker. Подключения принадлежат org; profile/skill binding выбирает connection version + tools. При Start закрепляются alias, schemas, permission/effect policy и content hash. Секреты — существующие secret refs, не поле prompt/журнала; Run grant не пересылается upstream. Proxy проверяет Run/grant cancellation на каждом вызове, выделяет изолированную upstream session, включает bounded timeout/log/result и доступный diagnostic.

V1: remote Streamable HTTP, tools/list/tools/call. Stdio требует отдельного изолированного runner и сюда не включается. Tool annotations не считаются разрешением для side effects; permission/effect задаёт оператор. Unknown исход внешней записи не ретраится вслепую. Перед заменой/deletion подключения старый Run не переключается на новое; отзыв прав прекращает следующий вызов даже при pin.

Техническая основа: [MCP tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools), [MCP security](https://modelcontextprotocol.io/docs/2025-11-25/tutorials/security/security_best_practices). Предлагаемая транспортная версия сверяется с фактическим rmcp; protocol negotiation и поддержка V1 доказываются настоящим HTTP MCP server, не документацией.

## Что проверять при реализации

Disposable PostgreSQL + настоящий dispatcher/gateway/worker, записанные provider requests и настоящий HTTP MCP server, Playwright над актуальными API. Focused red должен достичь нарушаемого assertion, не pool timeout. Подмена копией SQL/политики запрещена. Для каждой стадии сохранить exact SHA, task/run/operation IDs, команду, red/green, mutation и правдивое ограничение; shared Dev restart делает пользователь.
