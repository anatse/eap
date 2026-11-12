# Управляемый исполнитель — черновик

## M1 — граница сервиса (ратифицировано 2026-09-14: B)

Вариант A: lifecycle внутри `apps/server`. Меньше deployment units, но тяжёлые
наблюдатели, retries и Kubernetes watches конкурируют с API и повторяют проблему
CPU/памяти. Вариант B, принят: отдельный опциональный `agent-controller`,
который использует публичный task/run/MCP контракт. Server хранит истину и policy;
controller планирует среды, но не получает обходных внутренних полномочий.

## M2 — совместимость внешнего и управляемого пула (ратифицировано 2026-09-14: B)

Вариант A отклонён: в каждой области работает только external либо managed режим.
Он проще, но не позволяет постепенно подключать managed pool и одновременно
использовать специализированных внешних агентов.

Вариант B, принят: оба получают одно claimable событие. Режим dispatch на System/repo:
external, managed или mixed. В mixed обычная CAS/lease гонка определяет одного
владельца; managed controller не резервирует задачи заранее «для себя».
Task queue и Agent Run остаются общими. Повтор события идемпотентен.

## M3 — модель процесса и нагрузки (ратифицировано 2026-09-14: B)

Вариант A отклонён: периодический полный обход задач, репозиториев или их файлов.
Его нагрузка растёт с размером системы и сохраняется в покое.

Вариант B, принят: controller event-driven — consumer group + durable reconciliation с backoff и jitter.
Reconciliation ограничена изменившимися/нетерминальными объектами, постранична и
имеет concurrency/rate limits. Нет полного обхода файлов репозиториев или tight loop.
Readiness и метрики разделяют idle, waiting, throttled и unhealthy. На idle процесс
не потребляет CPU пропорционально числу файлов/задач.

Каждая попытка — Kubernetes Job с deadline, requests/limits, namespace/service
account, read-only root где возможно, ephemeral volume и сетевой политикой.
Controller не монтирует docker socket и не хранит checkout. Ожидание внешней
операции использует continuity checkpoint и удаляет Job.

## M4 — изоляция и fallback (ратифицировано 2026-09-14: B)

Вариант A отклонён: автоматически запускать обычный container при недоступной
Kata. Такой fallback молча ослабляет согласованную границу.

Вариант B, принят: профиль требует минимальный isolation class. Kata используется,
когда класс этого требует и runtime подтверждён. Обычный container MAY быть
разрешён администратором только профилю меньшего риска; отсутствие Kata не должно
молча снижать класс. Фактический runtimeClass, image digest, service account,
network policy и ресурсы сохраняются в attempt.

Image выбирается из allowlist/digest профиля, не из текста задачи. Credentials
выдаются на run, отзываются при terminal/handoff. Workspace публикуется только
через MCP/checkpoint, а не общий writable mount между агентами.

## M5 — harness adapter (ратифицировано 2026-09-14: B)

Вариант A — controller напрямую зависит от API одной выбранной библиотеки.
Библиотека владеет agent loop, форматом событий, сжатием, resume и отменой;
controller переводит её состояние в Agent Run. Цена первого внедрения ниже,
но смена библиотеки затрагивает controller и сохранённое состояние, а поведение
continuity начинает зависеть от native session конкретного harness.

Вариант B, принят — платформа задаёт собственный небольшой версионируемый
`HarnessAdapter` contract, а agent-harness и/или harness-rs подключаются реализациями.
Контракт содержит readiness; start с context/profile/run grant; поток model/tool/
lifecycle events; usage; checkpoint request/ack; cancel; terminal outcome.
Платформа остаётся источником task state, policy и переносимого checkpoint;
adapter переводит библиотечные события, но не определяет их смысл. Цена — написать
и поддерживать adapter и contract suite, включая несовпадающие возможности библиотек.

В обоих вариантах structured tool calls проходят MCP, локальные shell/fs ограничены
sandbox-профилем, unknown usage не превращается в ноль. Версия библиотеки фиксируется
в attempt. Для B фиксируется также версия adapter protocol; необязательная функция
библиотеки не становится обязательной возможностью всех adapters без negotiation.
Spike continuity 1.2 на обеих библиотеках теперь выбирает первые реализации
принятого контракта и выявляет несовпадающие возможности, а не пересматривает
ownership task state, policy или checkpoint.

### Результат реального adapter spike (2026-09-14)

Временный Cargo-проект собран на Rust 1.98.1 с `agent-harness` 0.6.0-alpha.2
и `harness-rs`/`harness-rs-loop` 0.0.65. Запуск без модели и credentials
проверил для `agent-harness` readiness, реальный `sh` subprocess, нормализованный
поток `Started → Text → Exited(0)` и завершение канала. Для `harness-rs`
проверен реальный `MockModel → AgentLoop → Outcome::Done` путь; сеть и токены
не использовались. Собственные тесты `agent-harness`: 164 passed, включая
process-backed run и cancel; compaction tests `harness-rs-loop`: 7 passed.

Вывод: `agent-harness` подходит как process/CLI event adapter, а `harness-rs`
как управляемый loop/tools/compaction adapter. Ни одна библиотека не владеет
платформенным task state или переносимым checkpoint, поэтому cold recovery,
MCP-доступ к Enterprise Git Platform и внешняя идемпотентность остаются
следующими интеграционными тестами controller. Два upstream набора тестов
(`cancellation`, `golden_path`) не собрались из-за отсутствующих в опубликованном
crate dev-dependencies (`tracing_subscriber`, `once_cell`); это ограничение
evidence библиотеки, а не основание считать cancel или checkpoint проверенными.

### Проверка отдельного controller consumer (2026-09-14)

Добавлены `apps/agent-controller` и `crates/agent-controller`. При
`APP_AGENT_CONTROLLER_ENABLED=false` процесс завершается до создания Kafka
consumer. Включённый процесс с `APP_AGENT_CONTROLLER_MODE=managed` и
`APP_KAFKA_BROKERS=127.0.0.1:9092` подключён к реально работающему Redpanda в
minikube (`kubectl`, context `fedora`, pod `platform-dev/...` в состоянии
`1/1 Running`) и подтвердил подписку на `task-status-changed`.

14 сентября выполнен live smoke на задаче
`87d0d670-4c12-4d25-9b4c-661be72f8744`: событие произведено в topic, consumer
построил `ManagedWorker` plan и через `PlatformTaskClient` вызвал REST atomic
claim. Платформа вернула `in_progress` и claimant
`11111111-1111-1111-1111-111111111111`; повторная доставка того же события
получила ожидаемый `409 Conflict`. После проверки задача освобождена и снова
имеет статус `open`. Это доказывает event → plan → atomic claim и идемпотентную
гонку. В следующем проходе добавлен durable ledger intent: файл с устойчивым
`operation_key` создаётся до claim, а повторная доставка после успешного claim
видит состояние `Claimed` и не вызывает API повторно. Live-проверка с двумя
одинаковыми событиями создала один intent и один `in_progress`; после проверки
задача освобождена и возвращена в `open`. Ledger пока является локальной
границей controller; сверка с платформой и создание Kubernetes Job остаются
задачами 2.2–2.3.
Ledger учитывает lifecycle задачи: если прежний intent `Claimed`, но REST
показывает, что task снова `open` после release, создаётся новый pending intent
для следующей попытки. При статусе `in_progress` повторная доставка остаётся
подавленной. Все переходы ledger записываются атомарно через temporary file и
rename, поэтому падение controller во время записи не оставляет частичный JSON
intent.
Controller также ведёт bounded metrics без сканирования очереди: количество
events/plans/claims/blocked/redeliveries и операторские состояния
`idle/running/waiting/throttled/unhealthy`; snapshot пишется при shutdown для
диагностики нагрузки и причин простоя.
Event loop использует тот же положительный `reconcile_interval` с
`MissedTickBehavior::Skip`: после паузы не образуется очередь просроченных
циклов, а на tick controller выполняет только bounded reconciliation boundary.

В доменном слое controller добавлены `AgentProfile`, `TaskRequirements`,
детерминированный `select_profile` и `ManagedJobSpec`. Подбор сохраняет причины
исключения профилей, требует readiness/capabilities и не принимает профиль с
более слабым isolation. Построение Job требует image digest и положительный
deadline; для Kata явно выставляется `runtimeClass`, поэтому fallback в обычный
runtime невозможен. Добавлен отдельный `KubernetesJobClient` на Kubernetes API:
он ищет Job по label `platform.example/operation-key` и создаёт только уже
согласованный manifest. В manifest нет Docker socket или общего checkout;
controller пока не подключает автоматическое создание к event loop, потому что
profile selection, grant и platform reconciliation ещё не заведены в runtime.
Manifest дополнительно фиксирует `requests=limits`, `parallelism=1`,
`completions=1`, `backoffLimit=0`, non-root security context, запрет privilege
escalation, отключённый автоматический service-account token и отдельный
`emptyDir` workspace. Это ephemeral рабочее место, а не общий checkout.
Adapter также умеет удалить единственный Job по operation key после terminal или
waiting-состояния; при обнаружении нескольких совпадений удаление отклоняется,
чтобы не скрывать дублированное исполнение.
Каталог профилей теперь имеет строгий JSON-контракт (`ProfileCatalog`) с
версиями, readiness, capabilities и isolation; неизвестные поля отвергаются.
Выбор использует этот каталог детерминированно и не допускает неявного профиля
или fallback. Runtime controller теперь требует
`APP_AGENT_CONTROLLER_PROFILE_CATALOG` для `managed/mixed`; без него dispatch
остаётся заблокированным до claim. Для `external` этот параметр не нужен, так
что отключение managed-пула не ломает внешних workers.
Добавлен также `build_run_grant`: capability matching отделён от profile
`allowed_tools`; инструменты проходят пересечение profile tool allowlist, task
allowlist и policy allowlist, а deadline ограничивается
минимумом profile/request. Пустое пересечение обязательного доступа — deny, не
fallback. В runtime этот grant пока не сериализуется в Agent Run, это следующая
platform API boundary.
Обязательные capabilities исключают профиль, необязательные hints сохраняются
в результате выбора как `unmatched` и не меняют grant.
Доменный `ManagedRunIntent` теперь связывает operation key, task/repository,
неизменяемую версию профиля и `RunGrant`. Он сериализуем для platform API и не
содержит PAT, token или secret-поле; выдача credential остаётся отдельным
SecretStore-шагом. REST client controller теперь выполняет компенсируемую
последовательность `create Agent Run → claim task`: при проигрыше claim вызывает
platform transition `cancelled`, а ошибка компенсации попадает в лог. Это не
оставляет managed run без владельца при гонке с external worker.

Live smoke 14 сентября подтвердил последовательность на реальной задаче:
`managed-smoke@1` был выбран из каталога, Agent Run создан с id
`8dbe1929-ba8f-4e37-99d0-14ba8b95d757`, затем task получил `in_progress` и claim.
После проверки run переведён в `cancelled`, task освобождён и возвращён в
`open`. Smoke не создавал Kubernetes Job; это остаётся отдельной границей
после platform grant/reconciliation.

## Lifecycle

task claim → profile selection → run/policy → Job requested → running → checkpoint/
waiting → resumed new attempt → completed/failed/cancelled/timed_out. Созданный Job
имеет устойчивый operation key; restart controller сверяет Kubernetes и платформу,
не создавая дубликат. Исчезнувший Job без terminal report становится lost и
восстанавливается по принятому continuity-контракту в пределах retry/budget policy.

## Проверка

Реальный Kubernetes Job и отдельный процесс controller; два controller instance;
Kafka redelivery; restart до/после Job create; kill pod; missing Kata; revoke;
waiting без pod; 10k задач/files при idle и bounded reconciliation. CPU/memory
измеряются, но конкретные пороги требуют отдельного эксплуатационного решения.

M1-B, M2-B, M3-B, M4-B и M5-B ратифицированы пользователем 2026-09-14.

## Решение: конкуренция реплик за managed intent (2026-09-30)

Для обработки intent выбрана аренда на стороне платформы (вариант A): выдача
due-intent атомарно закрепляет строку за одним экземпляром контроллера на
ограниченное время; переходы состояния используют compare-and-set по
ожидаемым состоянию и `run_id`. Пока аренда действует, другие реплики не
получают этот intent из due-выборки. Это сохраняет работу без отдельного
лидера Kubernetes и допускает восстановление после смерти держателя аренды.

Также выбран вариант C: `ClaimConflict` означает только claim другого
исполнителя. Совпадение субъекта `claimed_by` с субъектом контроллера не
является конфликтом. Аренда сериализует две реплики, даже если они используют
одни учётные данные; проверка субъекта не даёт ошибочно блокировать intent,
если задача уже закреплена за тем же контроллером после прерванного dispatch.
