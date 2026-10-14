# План реализации

Постановка принята; каждый MR содержит ближайший завершённый вертикальный срез.
Поправка D15 от 2026-10-07 следует решению пользователя: Git-стадия без
profile_version выбирает последнюю доступную версию при новом Start и
закрепляет её в execution. Документальная поправка требует merge/adoption
до реализации; она не завершает 4.4. В срез 4.4 входит importer → Start →
resolved binding → существующий controller → traced Explore Run и показ
выбранной версии. Проверки: обновление каталога влияет только на новый Start;
повтор ключа/replay/restart сохраняют pin; недоступный профиль не оставляет
execution/task/outbox. Старые explicit pins и observation сохраняются.
V1 включает разделы 1–5. V2 редактора планируется отдельно после V1;
она не является зависимостью приёмки V1. Исполнитель каждого среза — модель
реализации уровня Sonnet; изменение решений D1–D6 — отдельное архитектурное ревью.
Перед каждой реализацией: claim → Agent Run → focused red на реальном артефакте
→ green → traced commit/MR; сборки и evidence в отдельном `.worktrees`.

## 1. Определение и просмотр без исполнения

- [x] 1.1 Реализовать контракт Git-документа и его проекцию с единым валидатором (Luna — явный выбор пользователя вместо рекомендации Sonnet; REQ-PLW-001; без зависимостей; доказательство: импорт настоящего YAML отклоняет неизвестные роли/gates, циклы, недостижимые узлы и принимает корректный документ; ловушка: тест перепечатывает схему или новый документ расширяет права). Проверки и red/green: `evidence/ai-product-lifecycle-workbench-1-1.md`.
- [x] 1.2 Предъявить опубликованную версию в просмотрщике этапов и связей (Luna — явный выбор пользователя вместо рекомендации Sonnet; REQ-PLW-001, REQ-PLW-004; зависит от 1.1; доказательство: red/green REST тест читает реальный документ и проверяет projection, importer тест импортирует YAML через Git, браузер показывает версию, оба tracks, переходы, роли и условия, текстовое представление доступно клавиатурой; ловушка: статическая картинка отдельно от реального документа; evidence: `evidence/ai-product-lifecycle-workbench-1-2.md`).

## 2. Запуск и реальная проекция

- [x] 2.1 Связать version-pinned execution с существующим change и идемпотентным запуском (Luna — явный выбор пользователя вместо рекомендации Sonnet; REQ-PLW-002, REQ-PLW-006; зависит от 1.1, 1.2; доказательство: реальный Git importer публикует checked-in YAML, REST/MCP/UI показывают запись с закреплёнными SHA, повтор ключа возвращает прежний execution, новая публикация действует только для новых запусков; ловушка: дублируется task dispatch или версия переопределяется при restart; evidence: `evidence/ai-product-lifecycle-workbench-2-1.md`).
- [x] 2.2 Связать результаты Discovery с intent/spec и показать их в execution (Luna — явный выбор пользователя вместо рекомендации Sonnet; REQ-PLW-003, REQ-PLW-004; зависит от 2.1; доказательство: ссылки на настоящие версии документа/беседы/evidence разрешимы, отрицательная гипотеза заканчивается без Delivery; ловушка: research существует только в тексте названия узла; evidence: `evidence/ai-product-lifecycle-workbench-2-2.md`).
- [x] 2.3 Отразить состояния Delivery и раскрыть coding-цепочку в просмотрщике (Luna — явный выбор пользователя вместо рекомендации Sonnet; REQ-PLW-004, REQ-PLW-005; зависит от 2.2; visits синхронно фиксируются при записи исходных объектов, GET остаётся без побочных эффектов; доказательство: API/MCP/UI совпадают на реальных attempts, checkpoint, checks и Dev versions, история переходов durable; terminal run без evidence не зелёный; ловушка: сортировка по времени заменяет parent links или raw event объявляет успех; evidence: `evidence/ai-product-lifecycle-workbench-2-3.md`).

## 3. Управление и человеческие решения

- [ ] 3.1 Провести durable pause/resume через controller и просмотрщик (Sonnet; REQ-PLW-006, REQ-PLW-007; зависит от 2.3; доказательство: пауза конкурирует с reservation, переживает restart изолированного controller, запрещает новый dispatch и показывает pausing до acknowledgement; resume сохраняет gates/версию/checkpoints; ловушка: UI paused при ещё выполняющейся работе).
- [ ] 3.2 Провести отмену принадлежащей работы без удаления результатов (Sonnet; REQ-PLW-006, REQ-PLW-007; зависит от 3.1; доказательство: cancelling → cancelled наблюдается на настоящем execution; чужой run продолжает работу, evidence/MR доступны; ловушка: cancel task выдаётся за подтверждённую остановку всех jobs).
- [ ] 3.3 Связать существующие согласования и return переходы с историей (Sonnet; REQ-PLW-003, REQ-PLW-008; зависит от 3.2; доказательство: решение на настоящей странице меняет проекцию, rework создаёт новое посещение, resume не обходит gate; ловушка: локальная кнопка approve подменяет серверное решение).

## 4. Устойчивость команд

- [ ] 4.1 Доказать авторизацию, revision conflicts и восстановление команд во всём срезе (Sonnet; REQ-PLW-002, REQ-PLW-006, REQ-PLW-007; зависит от 3.3; доказательство: реальная БД/маршруты отвергают чужой repo/object и stale command, повтор/reconciliation не дублирует dispatch; ловушка: RBAC проверен только скрытием кнопки).


### Дополнение исполнения — выполнить до сквозной приёмки 5.1

Основание: уточнение пользователя 2026-10-06 и design D8–D12. Эти задачи
дополняют текущий change; 5.1 остаётся открытой. Новые IDs требований получены
allocate_requirement_ids. Детали D8–D12 предъявляются для design-ревью до
реализации. Рекомендация моделей: архитектурная развилка Opus → Sonnet,
реализация Sonnet; Luna допустима при явном выборе пользователя.

- [ ] 4.2 Расширить версионируемый контракт стадии и импорт hooks/profile/execution binding с явной совместимостью v1 (Opus → Sonnet; REQ-PLW-009, REQ-PLW-010, REQ-PLW-011; зависит от 4.1 и design-ревью D8–D12; доказательство: настоящий Git YAML и importer отклоняют неизвестные skills/profile/backend, фиксируют версии, показывают поля REST/MCP/UI, старый execution не начинает dispatch; ловушка: role доступа используется как профиль агента или v1 автоматически запускает исторические задачи).
- [ ] 4.3 Провести текущий Kubernetes dispatch через AgentExecutionAdapter и durable invocation (Sonnet; REQ-PLW-011, REQ-PLW-012; зависит от 4.2; доказательство: controller запускает настоящий Job с traced Run, повтор outbox/restart восстанавливает одну операцию; ловушка: trait существует, а реальный dispatch продолжает прямой вызов Kubernetes).
- [ ] 4.43 Сделать разрешение текущего каталога профилей общим для Start и controller (Luna; REQ-PLW-009, REQ-PLW-010; зависит от 4.3 и принятия D15; доказательство: существующая проекция каталога и правила допуска вынесены в переиспользуемый слой без копирования алгоритма, REST/MCP и controller feed используют один источник, ready/deleted/assignment/role/runtime/deployment проверяются одинаково, обновление профиля не требует менять runtime pin; focused red/green на настоящем catalog feed и выборе; ловушка: второй resolver или трактовка RBAC role как роли агента. Git-контракт и Start пока сохраняют прежнее поведение).
- [ ] 4.44 Разрешить Git-ссылку на профиль без номера версии в importer и просмотрщике (Luna; REQ-PLW-010; зависит от 4.43; доказательство: настоящий Git YAML без profile_version импортируется с сохранением отсутствия номера, явные положительные версии и неизвестные ссылки проверяются прежним механизмом, REST/MCP/UI отличают актуальную ссылку от точного pin; focused red/green на Git importer; до реализации 4.45 Start с неразрешённой версией безопасно отклоняется до execution/task/outbox. Рабочий процесс пока сохраняет явный pin; ловушка: отсутствующая версия становится нулём или importer закрепляет её навсегда).
- [ ] 4.45 Разрешить и атомарно закрепить профиль при новом Git Discovery Start (Luna; REQ-PLW-009, REQ-PLW-010, REQ-PLW-014; зависит от 4.44; доказательство: настоящие REST/MCP Start используют общий resolver 4.43, новая execution сохраняет выбранную текущую допустимую версию отдельно от Git SHA/hash и показывает её в UI; повтор ключа до повторного разрешения возвращает тот же execution/session/task, обновление каталога влияет только на следующий новый Start, unavailable профиль не оставляет execution/task/outbox; checked-in процесс убирает числовой pin; focused red/green на реальном маршруте с БД, explicit pins и schema v1 сохранены; ловушка: каталог разрешается заново при replay/retry или новая версия меняет историю).
- [ ] 4.4 Запустить Discovery из импортированной Git-спецификации через существующий controller (Luna; REQ-PLW-009, REQ-PLW-013, REQ-PLW-014; зависит от 4.45 и принятия D15; следует D15 (последняя доступная версия при новом Start, затем immutable pin) и D13.1: Git — самостоятельный вход, отсутствие intent закрепляется явно; доказательство: настоящий importer → Start из браузера без служебных UUID/SHA → pinned execution/visit и durable outbox → controller создаёт одну связанную рабочую Explore-сессию и один traced Explore Run с Git-источником; повтор Start/outbox и controller restart не создают вторую сессию, задачу или Run; ловушка: ручная постановка task, ручной Explore result, неявно выбранная реплика или intent SHA-заглушка).
- [ ] 4.42 Принять результат Git-Discovery от исходного Explore Run и проверить переход (Luna; REQ-PLW-009, REQ-PLW-013, REQ-PLW-014; зависит от 4.4; следует D13.1–D13.2: отсутствие intent остаётся явным, результат принадлежит конкретному visit; доказательство: controller callback от реального Explore Run проходит проверку output/source и сохраняется как typed result, допустимый следующий узел виден в БД/REST/MCP/UI, human gate не запускает Delivery, duplicate/late/foreign callback отклоняются; ловушка: ручная публикация результата или поздний ответ старого visit продвигает новый).
- [ ] 4.41 Запустить Discovery из исходного диалога отдельной рабочей Explore-сессией (Luna; REQ-PLW-009, REQ-PLW-013, REQ-PLW-014; зависит от 4.42; следует D13.2: режим исходной беседы сохраняется, последняя реплика не становится поручением без явного выбора пользователя; доказательство: браузерный Start связывает исходный диалог, отдельную идемпотентную Explore-сессию и проверенное dispatch/result поведение; ловушка: запуск в исходной сессии или ручной ввод session_id).
- [ ] 4.5 Исполнить before/main/after с pinned скилами и восстановлением фаз (Luna — явный выбор пользователя; REQ-PLW-009, REQ-PLW-010, REQ-PLW-012, REQ-PLW-013, REQ-PLW-024; зависит от 4.41 и принятия поправки D8/D23; доказательство: реальные failing before/after блокируют main/переход, recovery не повторяет completed hook и сохраняет pins/budget/model-limit, human-stage after ждёт durable решения; отдельные product_process_phase_invocation и Run проходят настоящий gateway/adapter trace, hook не закрывает ответственную task, pre-DAG использует operations trace, UI/REST/MCP показывают каждую фазу; ловушка: неизвестный скил даёт StageSkipped, task.complete подменяет завершение hook, произвольные phase-tasks обходят adoption или after считается необязательным).
- [ ] 4.6 Провести готовые Delivery стадии и gates через scheduler с evidence текущего посещения (Sonnet; REQ-PLW-009, REQ-PLW-012, REQ-PLW-013; зависит от 4.5; доказательство: approved spec → task DAG → coding → exact-SHA checks → реальная Dev verification → review/acceptance, rework создаёт новое посещение, pause/cancel подтверждает executor; ловушка: старые связанные MR/checks делают новое посещение зелёным).
- [x] 4.7 Запустить агента через Jenkins adapter и восстановить потерянный submit response (Opus → Sonnet; REQ-PLW-011, REQ-PLW-012, REQ-PLW-013; зависит от 4.3 и design-ревью Jenkins dedup; доказательство: настоящий Jenkins job запускает harness, operation/run/output разрешимы, lost response/restart не создаёт второй build, cancel ждёт остановки; ловушка: Jenkins SUCCESS или idempotency parameter без уникальности считается достаточным).
- [ ] 4.8 Отправить invocation во внешнюю многоагентскую систему через согласованный адаптер (Opus → Sonnet; REQ-PLW-011, REQ-PLW-012, REQ-PLW-013; зависит от 4.3 и design-ревью протокола/доступной системы; доказательство: реальный внешний агент принимает сообщение, исполняет шаг и возвращает проверенный результат, duplicate/foreign/stale callback и unknown delivery безопасны; ловушка: HTTP ACK или echo receiver выдаётся за выполненный агентом шаг).
- [ ] 4.9 Предъявить единую проекцию всех фаз и адаптеров в workbench (Sonnet; REQ-PLW-004, REQ-PLW-010, REQ-PLW-013; зависит от 4.6; D19: первая приёмка проекции на Kubernetes, Jenkins/external проверяются в 5.2/5.3; доказательство: браузер/REST/MCP показывают before/main/after, pinned skill/profile, Run, operation, evidence, blockers и legacy observation; ловушка: статическая карточка скрывает реально пропущенный hook).

### Дополнение управления — выполнить до сквозной приёмки 5.1

Основание: уточнение пользователя 2026-10-06, REQ-PLW-014 и REQ-PLW-015,
design D13–D14. Это продолжение текущего change, без новых механизмов Git
import, диалогов, очереди или coding orchestration. session_id — внутренний
параметр Start; человек действует через интерфейс. Пользователь явно принял
D13.1–D13.2 и D14.1–D14.2 сообщением «Принимаю» 2026-10-06; архитектурная
блокировка этих развилок снята, зависимости реализации сохраняются.
Документирование и merge этого
дополнения не завершают реализацию 4.4 или приёмку 5.1. Прежние статусы задач
и evidence не пересматриваются этим дополнением.

- [ ] 4.10 Провести ручной запуск выбранного этапа через существующий controller (Sonnet; REQ-PLW-006, REQ-PLW-009, REQ-PLW-014, REQ-PLW-015; зависит от 4.6; следует принятому D14.1 (один текущий путь и безопасная остановка перед переключением); доказательство: выбор не-entry этапа через UI с проверенными Git/диалог входами сохраняет авторизованную revision/idempotent команду и один visit/intent/task/run, существующий adapter выполняет шаг, незапущенные предшественники не становятся succeeded; gates, активная работа и legacy observation проверяются реальным маршрутом и controller; ловушка: ручная кнопка обходит gates или создаёт параллельный dispatcher).
- [ ] 4.11 Провести повтор этапа с новым посещением и проверкой актуальности зависимых результатов (Sonnet; REQ-PLW-002, REQ-PLW-005, REQ-PLW-007, REQ-PLW-012, REQ-PLW-015; зависит от 4.10; следует принятому D14.2 (расчёт зависимостей, показ последствий до команды и проверка актуальности без автоматического rerun); доказательство: повтор через UI выбирает прежние или актуальные входы, сохраняет предыдущие visit/MR/evidence и создаёт новый invocation, late callback и duplicate command не завершают новое посещение, зависимости на заменённых выходах требуют повторной проверки; budget и model-limit ожидание не сбрасываются; ловушка: перезапись истории, старые checks завершают новый visit или ручной повтор даёт бесплатные coding-попытки).
- [ ] 4.12 Предъявить интерфейсные пути Git/диалог и управление этапами без служебных идентификаторов (Sonnet; REQ-PLW-004, REQ-PLW-013, REQ-PLW-014, REQ-PLW-015; зависит от 4.9 и 4.11; доказательство: браузерный прогон локального commit/push без предыдущей беседы, запуска из диалога, выбора Delivery этапа и повтора с новыми входами показывает provenance, blockers и последствия команды; REST/MCP совпадают с UI, обработаны отсутствие intent и ввод обязательной цели по принятому D13.1; ловушка: человек вынужден пользоваться MCP/curl, вручную вводить UUID/SHA или статическая карточка скрывает отсутствующий dispatch).

## 4. Дополнение provider recovery (проект 2026-10-09)

Реализация следующих строк разрешается после merge/adoption D16–D18 и
REQ-PLW-016…018. Пользователь принял D16 и D17 2026-10-13 (4.46–4.48
разрешены); ревью D17 уровня Opus проведено 2026-10-14, уточнения приняты
(design.md D17), D18 уточнён, но ещё не принят, поэтому 4.49 ждёт его. Архивный model-limit-continuation не переоткрывается.
Эти срезы не закрывают 5.1 и не добавляют ей новые неявные зависимости.

- [ ] 4.46 Провести max_provider_attempts из новой версии профиля через UI/catalog validation и immutable controller pins до настоящего managed retry reservation (Sonnet; REQ-PLW-016, REQ-PLW-018; зависит от 4.45 и принятия D16; доказательство: профиль без поля сохраняет старую политику, профиль с 5 останавливает цепочку после пятого provider-отказа, бюджетный admission не расходует счётчик, два reserve/restart/эскалация не обходят предел, прежние wait/cancel/pause/resume-wait проходят; ловушка: настройка только UI, чтение latest profile или расход coding max_attempts).
- [ ] 4.47 Сохранять авторитетный типизированный исход model request в существующем admission/usage пути с проверкой Run/request/deployment pins и идемпотентностью (Sonnet; REQ-PLW-017; зависит от 4.46 и принятия D17; доказательство: настоящий adapter/gateway сохраняют success/transient/permanent исходы, повтор receipt не дублирует запись, foreign/late receipt не меняет текущий permit, admit и receipt отклоняют deployment, не закреплённый на Run, advisor deployment закреплён на Run и его receipt принимается; ловушка: доверить произвольную сводку Job или считать бюджетный отказ запросом модели; breaker не включается до 4.48).
- [ ] 4.48 Провести shared circuit breaker deployment entity (общий для его версий) через durable pause, admission, один probe permit и UI каталога/ожидания (Sonnet после ревью D17 уровня Opus; REQ-PLW-017, REQ-PLW-018; зависит от 4.47; доказательство: 3 временных отказа открывают паузу 300 с, два процесса получают один probe, success закрывает, timeout и смерть worker безопасно освобождают permit, late/duplicate ответ не закрывает новый breaker, отказ deployment_circuit_open не расходует coding max_attempts и max_provider_attempts, новая версия deployment не обходит открытый breaker, стрим probe обрывается общим пределом длительности, старый профиль/deployment и reset/budget/cancel/pause сохраняются; ловушка: локальный счётчик, общий breaker по имени модели или несколько запросов после cooldown).
- [ ] 4.49 Доказать автоматическое controller-driven продолжение review follow-up после timeout с закреплённым профилем и обновлённым worker (Sonnet; REQ-PLW-016, REQ-PLW-017, REQ-PLW-018; зависит от 4.46 и 4.48; доказательство: реальный request/Run получает timeout, retry ждёт и продолжает прежний checkpoint, агент публикует исправление proposal и отвечает на замечания того же MR, receipts до/после не содержат дублей, второй дочерний Run одного родителя отклоняется ограничением на parent_run_id, grant продолжения с Job отзывается при cancel; историческая отмена восстанавливается только явно разрешённой audit-командой; ловушка: ручной claim/result/SQL или merge MR объявляются сквозным успехом).


## 4. Дополнение diagnostic limits и token budget (проект 2026-10-12)

Пользователь принял D20 и REQ-PLW-019…021 2026-10-13: 4.50–4.52 разрешены.

- [ ] 4.50 Убрать скрытый предел ответа при отсутствии max_output_tokens и отделить настройку ответа от общего бюджета (Sonnet; REQ-PLW-019; зависит от принятия D20; доказательство: red/green на реальных compatibility/propose/coding handlers и runtime adapter захватывает HTTP-запрос без max_tokens/max_completion_tokens при budget off и null, явно заданный предел одинаков в диагностике/runtime, UI позволяет задать/очистить его без включения budget; ловушка: заменить 200 большим скрытым default или исправить только propose).
- [ ] 4.51 Проверять совместимость budget и различать невозможный request reservation от временного недостатка остатка (Sonnet; REQ-PLW-020; зависит от 4.50 и принятия D20; доказательство: UI/API отказывают 8192/1800/16364 до сохранения, input плюс output больше пустого лимита не делает provider POST и не получает бессмысленный retry, временный остаток использует существующий ledger/ожидание, старые несовместимые записи диагностируются; ловушка: проверка только браузера, новый budget ledger или очистка unknown usage).
- [ ] 4.52 Отделить budget/configuration отказ проверки от вердикта пригодности модели в API и UI (Sonnet; REQ-PLW-021; зависит от 4.51 и принятия D20; доказательство: focused handler/browser red/green показывает «запрос модели не отправлен» при budget denial и нулевой provider POST, прежний admission той же конфигурации не отзывается бюджетным отказом, изменённый hash требует нового допуска, length отделяется от необъяснённого invalid JSON; ловушка: любой token_budget помечается model-refused или старый допуск переносится на новый hash).

Эти задачи не снимают budget gates и не объявляют подтверждённой причину прежнего invalid_model_stream. Приёмка использует настоящие запросы, а не вручную выставленный admission.

## 5. Приёмка первой версии

- [ ] 5.1 Предъявить сквозной Discovery/Delivery прогон и evidence просмотрщика (Sonnet; REQ-PLW-001, REQ-PLW-002, REQ-PLW-003, REQ-PLW-004, REQ-PLW-005, REQ-PLW-006, REQ-PLW-007, REQ-PLW-008, REQ-PLW-009, REQ-PLW-010, REQ-PLW-011, REQ-PLW-012, REQ-PLW-013, REQ-PLW-014, REQ-PLW-015; зависит от 4.9 и 4.12; доказательство: реальный controller-driven пример с before/main/after и запуском агентов через Kubernetes и фактическим Dev по D19; Jenkins и внешняя система предъявляются отдельно в 5.2/5.3, definition SHA, execution/task/run IDs, focused red/green, checks на точном SHA, фактическая Dev version, решения, пауза/возврат/отмена и браузерное наблюдение сохранены вместе; включены вход из Git без предыдущей беседы, ручной выбор/повтор этапа и актуальность зависимых результатов; сценарий паузы execution при retry, ждущем model limit, показывает безопасную границу без нового Run/Job до resume, ровно один дочерний Run после resume, cancelled retry и отозванный grant при отмене, 409 для resume-wait у paused execution; протокол до/после содержит SHA сервера из build-info, execution/task/retry/run IDs и время сброса лимита; ловушка: JSON fixtures, ручные Discovery результаты, auto-completed Run после merge или compile заменяют запуск продукта).
- [ ] 5.2 Предъявить отдельную живую приёмку Jenkins backend в том же lifecycle (Sonnet; REQ-PLW-010, REQ-PLW-013; зависит от 4.7 и 4.9; D19; доказательство: реальный controller dispatch через Jenkins, pinned envelope, submit/lookup/observe/cancel, recovery неизвестного submit и смены owner без дублирования, связанные Run/evidence и отсутствие token в журнале; ловушка: standalone adapter или Job без агентского результата объявляется полной приёмкой).
- [ ] 5.3 Предъявить отдельную живую приёмку выбранного внешнего backend (Opus для выбора контракта, затем Sonnet; REQ-PLW-010, REQ-PLW-013; зависит от 4.8 и 4.9; D19; доказательство: реальный внешний агент через согласованный API исполняет работу, возвращает проверяемые связанные артефакты; unknown submit/dedup/auth/observe/cancel/recovery подтверждены; ловушка: система не выбрана, generic HTTP или fixture выдаётся за backend).

Условия старта и последовательность внутренних срезов оставшихся задач: [обзор готовности от 12 октября](readiness-review.md). Пункты 5.2/5.3 не являются зависимостями 5.1. Приёмка 5.1 не закрывает требования всех backend или весь change.

Восстановление 5.1, 2026-10-05: после человеческого reopen открыт Run `509bb60e-855f-46fc-a2dc-ca4917684e17` (Codex/GPT-6 помогает завершить попытку Luna). Исправлены найденные при прогоне ошибки ownership и durable-проекции, регистрация review/rework миграции, запись новой Discovery-версии во время паузы и gate на её точное человеческое согласование. Red/green и проверки: [evidence восстановления](../../../evidence/ai-product-lifecycle-workbench-5-1-recovery.md). Сквозная приёмка runtime/Dev/browser остаётся частью 5.1; checkbox остаётся открытым.

Post-merge прогон 2026-10-05: новый Run `c42c1b6a-a074-4586-b5b8-f404f43be89f` открыл execution `bcf92b96-6655-4fbd-8590-af596df864e7` на definition SHA merged master `004557d5dd648728f79b61db14f390fa30f53195`. Два Discovery результата сохранены с Git и conversation источниками; browser viewer и REST routes ответили успешно; pause/resume подтверждены на execution. Evidence: [отчёт](evidence/task-5.1-merged-runtime-20261005.md), [JSON](evidence/task-5.1-merged-runtime-20261005.json), [снимок viewer](evidence/task-5.1-merged-runtime-browser.png). Build-info не сообщает SHA backend binary или Dev version; specification plan, Dev verification, review и acceptance ещё отсутствуют. Задача остаётся `in_progress`, checkbox открыт.

## Вторая версия — редактор (не задачи V1)

После приёмки V1 отдельная постановка редактора: редактирование стадий/переходов,
ролей и условий того же документа, сравнение версий, общий валидатор, draft MR,
публикация человеком и доказательство сохранения версии текущего execution.
Задачи редактора не адоптируются этой постановкой.


## 4. Дополнение propose в процессе (решение 2026-10-13)

Пользователь выбрал отдельный propose перед specification (D21).
Следующие срезы разрешены после merge/adoption REQ-PLW-022, REQ-PLW-023, REQ-PLW-024.
Модель реализации — Sonnet; архитектурный выбор A/B уже принят.
Новый код не включает named skill в Rust prompt. Каждый срез заканчивается
работающим приращением; рабочий YAML меняется только в последнем срезе с
зарегистрированными и прочитанными обратно каталоговыми ссылками.

- [ ] 4.53 Поддержать привязку agent.skillsets основной фазы в схеме, importer и общей pinned invocation (Sonnet; REQ-PLW-023; зависит от 4.45 и merge/adoption D21; доказательство: настоящий Git importer принимает существующую точную версию, отклоняет unknown/foreign/version и сохраняет last-good projection, существующий Start атомарно фиксирует entity/version/hash, retry/replay сохраняют pin, реальные REST/MCP/UI показывают поля; старые определения/executions и пустой список совместимы; ловушка: notes последней mutable версии или task skill_tags подменяют каталог. До 4.54 новый propose адаптер не включается в рабочем YAML).
- [ ] 4.54 Провести отдельный propose adapter через controller, worker и подтверждённый publication result (Sonnet; REQ-PLW-022, REQ-PLW-023; зависит от 4.53 и 4.5; доказательство: реальная stage invocation создаёт traced propose Run, captured первый POST содержит уникальные notes каталога, worker проходит настоящий proposal validator и возвращает publication/MR/commit текущего visit, restart/retry сохраняют checkpoint/pins, before/after отказ блокирует переход, чужой/поздний callback не завершает новый visit, specification human gate сохраняется; ловушка: добавить enum/YAML без dispatch или объявить завершённый Job опубликованным proposal. Версия/контент named skill не вшиваются в код).
- [ ] 4.55 Подключить UI/REST/MCP propose из диалога к выбранному процессу и опубликовать рабочую конфигурацию (Sonnet; REQ-PLW-022, REQ-PLW-023, REQ-PLW-024; зависит от 4.54 и 4.41; доказательство: настоящий conversation command сохраняет исходную сессию, проверяет inputs/revision/права, идемпотентно связывает operations execution/visit/session/task/run и publication/product change, сохраняет старый standalone путь только без выбранного процесса; зарегистрированный skillset прочитан обратно, openspec/processes/ai-product-lifecycle.yaml содержит отдельный propose с agent.skillsets и переходами, misplaced specification.before_skills удалён атомарно с валидной заменой, live projection SHA совпадает с новым Git SHA; captured POST и browser на Kubernetes + текущем Dev показывают загрузку skill, human gate и post-MR follow-up; ловушка: YAML-only успех, fictional catalogue slug, silent legacy fallback или ручной claim/result. Проверить propose-post-mr-dispatch-test-case.md на целевом стенде; не исполнять его на чужом стенде).

Срезы 4.53–4.55 не завершают 4.5, 4.6 или 5.1 документированием.
Приёмка следует strategy/roadmap.html: один репозиторий, Kubernetes + Dev;
координация агентов и остальные backend не добавляются к этому исправлению.


### Дополнение Explore в процессе (решение 2026-10-13)

- [ ] 4.56 Продолжить исследовательский Explore в отдельном Propose выбранного процесса (Sonnet; REQ-PLW-025, REQ-PLW-022, REQ-PLW-023, REQ-PLW-024; зависит от 4.55 и 4.41, merge/adoption D22; доказательство: реальный UI/REST/MCP запускает Explore как Discovery, затем явная команда пользователя при подтверждённых входах создаёт одну связанную Propose-сессию/visit/invocation с сохранёнными результатами, историей и источниками; standalone Explore допускает выбор процесса и проверенный вход без фиктивного успеха предшественников; captured model POST содержит исследовательский контекст и skills Propose, исходная сессия остаётся Explore, duplicate/restart не создают вторую работу, pause/cancel/stale/active conflict/input blockers сохраняются; ловушка: сменить только UI label/session.mode, скопировать только последнюю реплику, считать successful Explore validated_hypothesis или перенести лишние grants).

4.56 не блокирует первый узкий срез 4.53. Перед adoption этих дополнений
нужно устранить parse_error неизвестного propose skillset и проверить актуальный
last_good_sha; удаление несуществующей ссылки само по себе не означает загрузки
skills основной фазы.
